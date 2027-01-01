#[path = "aside_lookup.rs"]
mod lookup;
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
async fn closing_a_side_question_protects_the_main_draft_until_a_visible_frame() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        for dismiss in [
            KeyEvent::from(KeyCode::Esc),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            let f = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&f).await;
            host.state.mini_replay = mini.then_some(3);
            host.state.composer.set_text("parked prompt");
            host.state.composer.move_left();
            let cursor = host.state.composer.cursor();
            assert!(host.state.request_aside(false).is_empty());
            assert!(draw(&mut host).contains("Side question"));
            host.handle_terminal_event(Event::Key(dismiss)).await;
            assert!(host.state.overlay.is_none() && !host.state.quit_armed);
            assert!(host.state.picker_barrier && host.awaiting_confirmation_frame());
            for buffered in [
                KeyEvent::from(KeyCode::Enter),
                KeyEvent::from(KeyCode::F(8)),
                KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL),
            ] {
                host.handle_terminal_event(Event::Key(buffered)).await;
            }
            super::fork_picker::draw(&mut host, 18, 6);
            assert!(host.state.picker_barrier);
            assert_eq!(host.state.composer.cursor(), cursor);
            assert_eq!(host.state.composer.text(), "parked prompt");
            assert_eq!(sent(&host), 0);
            assert!(host.active_job.is_none() && host.state.queued().is_none());
            assert!(draw(&mut host).contains("parked prompt"));
            assert!(!host.state.picker_barrier);
            assert_eq!(
                host.state
                    .handle_key(KeyEvent::from(KeyCode::Enter), Instant::now()),
                vec![Effect::SendPrompt("parked prompt".into())]
            );
        }
    }
    assert!(provider.turn_requests().is_empty());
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
async fn side_alias_opens_the_same_private_review_even_with_a_shadow_and_similar_commands() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_command(
        "SiDe",
        "---\ndescription: injected\n---\nprivate custom body",
    );
    f.write_command(
        "sidecar",
        "---\ndescription: unrelated\n---\nordinary command",
    );
    let mut host = test_host(&f).await;
    let commands = &host.state.commands;
    assert!(!commands.iter().any(|c| c.name.eq_ignore_ascii_case("side")));
    for (input, expected) in [("sIdE", "btw"), ("sidecar", "sidecar")] {
        let ranked = crate::tui::completions::filter_slash_commands(commands, input);
        assert_eq!(commands[ranked[0]].name, expected);
    }
    for invalid in ["/sidecar", "/side-help now", "Explain /side"] {
        assert!(!crate::tui::aside::command(invalid));
    }
    for startup in [
        "/side no dispatch",
        "/Side=hidden",
        " \u{feff}/SIDE\tno dispatch",
    ] {
        host.submit_initial(startup).await;
        assert!(host.state.overlay.is_none());
    }
    submit_draft(&mut host, "/SiDe clarify this").await;
    assert_eq!(menu(&host).question.as_str(), "clarify this");
    assert!(draw(&mut host).contains("Review side question"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(provider.turn_requests().is_empty());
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

#[derive(Default)]
pub(super) struct Duplex {
    main: Arc<tokio::sync::Notify>,
    side: Arc<tokio::sync::Notify>,
    waiting: Arc<tokio::sync::Notify>,
    bodies: std::sync::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl opencode_core::Provider for Duplex {
    fn name(&self) -> &str {
        "anthropic"
    }
    async fn stream(
        &self,
        request: opencode_core::CompletionRequest,
    ) -> Result<opencode_core::ProviderStream, opencode_core::ProviderError> {
        use opencode_core::{StreamChunk, TokenUsage};
        let side = request
            .system_prompt
            .starts_with("Answer the side question");
        let release = if side {
            assert!(request.tools.is_empty());
            self.bodies
                .lock()
                .unwrap()
                .push(serde_json::to_string(&request.messages).unwrap());
            self.side.clone()
        } else {
            assert!(!request.tools.is_empty());
            self.main.clone()
        };
        let mut chunks = vec![Ok(StreamChunk::TextDelta(if side {
            "SIDE".into()
        } else {
            "STREAMING".into()
        }))];
        if side {
            chunks.push(Ok(StreamChunk::Usage(TokenUsage {
                input_tokens: 17,
                ..Default::default()
            })));
            chunks.push(Ok(StreamChunk::ProviderCharge { usd: 0.17 }));
        }
        let waiting = self.waiting.clone();
        Ok(Box::pin(
            futures::stream::iter(chunks)
                .chain(futures::stream::once(async move {
                    if side {
                        waiting.notify_one();
                    }
                    release.notified().await;
                    Ok(StreamChunk::TextDelta(" final answer".into()))
                }))
                .chain(futures::stream::iter([Ok(StreamChunk::Done {
                    stop_reason: "end_turn".into(),
                })])),
        ))
    }
}

async fn foreground() -> (TuiFixture, Host, Arc<Duplex>) {
    foreground_with(|_| {}).await
}

async fn foreground_with(setup: impl FnOnce(&mut Host)) -> (TuiFixture, Host, Arc<Duplex>) {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut runtime = Runtime::build(fixture.options().runtime_options())
        .await
        .unwrap();
    let provider = Arc::new(Duplex::default());
    runtime.provider = provider.clone();
    let mut host = Host::new(runtime, fixture.options()).unwrap();
    host.rename_session(host.session_id, "Named".into());
    setup(&mut host);
    submit_draft(&mut host, "foreground prompt").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            host.drain_events();
            if host.state.stream_assistant.is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(host.state.busy && host.state.aside_turn.is_some());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
    (fixture, host, provider)
}

async fn side_started(host: &mut Host, provider: &Duplex) {
    let screen = draw(host);
    assert!(
        screen.contains("Ctrl+Y") && screen.contains("main prompt"),
        "{screen}"
    );
    approve(host).await;
    assert!(
        matches!(menu(host).phase, Phase::Waiting(..)),
        "{}",
        draw(host)
    );
    tokio::time::timeout(Duration::from_secs(4), provider.waiting.notified())
        .await
        .unwrap();
}

async fn main_finished(host: &mut Host, provider: &Duplex) {
    provider.main.notify_one();
    assert_eq!(next_turn(host).await.reason, TurnStopReason::Completed);
    assert!(!host.state.busy && host.state.aside_turn.is_none());
}

#[tokio::test]
async fn live_question_excludes_streaming_and_preserves_the_main_runner() {
    let (_fixture, mut host, provider) = foreground().await;
    submit_draft(&mut host, "/btw separate question").await;
    let screen = draw(&mut host);
    assert!(
        screen.contains("foreground prompt") && !screen.contains("STREAMING"),
        "{screen}"
    );
    // Streaming state can grow without invalidating the approved prefix.
    let id = host.state.stream_assistant.unwrap();
    let text = host
        .state
        .transcript
        .iter_mut()
        .find_map(|entry| match entry {
            TranscriptEntry::Assistant { message_id, text } if *message_id == id => Some(text),
            _ => None,
        })
        .unwrap();
    text.push_str(" LATER");
    side_started(&mut host, &provider).await;
    {
        let sent = provider.bodies.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert!(sent[0].contains("separate question") && sent[0].contains("foreground prompt"));
        assert!(!sent[0].contains("STREAMING") && !sent[0].contains("LATER"));
    }
    provider.side.notify_one();
    reply(&mut host).await;
    assert!(draw(&mut host).contains("SIDE final answer"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.busy && host.active_job.is_some());
    main_finished(&mut host, &provider).await;
    let history = serde_json::to_string(
        &host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap(),
    )
    .unwrap();
    assert!(history.contains("STREAMING final answer"));
    assert!(!history.contains("SIDE") && !history.contains("separate question"));
    assert_eq!(usage(&host).input_tokens, 17);
}

#[tokio::test]
async fn answered_after_main_turn_keeps_the_approved_snapshot_draft_and_queue() {
    let (_fixture, mut host, provider) = foreground().await;
    queue_text(&mut host, "waiting follow-up").await;
    host.state.composer.set_text("valuable draft");
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("btw");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Side question"));
    host.state.handle_paste("one separate request");
    host_key_plain(&mut host, KeyCode::Enter).await;
    side_started(&mut host, &provider).await;
    main_finished(&mut host, &provider).await;
    assert!(menu(&host).settled);
    assert!(!host.state.followups.running(host.session_id));
    assert_eq!(
        host.state.queued().unwrap().front().unwrap(),
        "waiting follow-up"
    );
    provider.side.notify_one();
    reply(&mut host).await;
    assert!(draw(&mut host).contains("SIDE final answer"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "valuable draft");
    let requests = provider.bodies.lock().unwrap();
    assert_eq!(requests.len(), 1);
    for text in ["STREAMING", "valuable draft", "waiting follow-up"] {
        assert!(!requests[0].contains(text));
    }
}

#[tokio::test]
async fn foreground_completion_invalidates_unsubmitted_review_and_pending_send() {
    let (_fixture, mut host, provider) = foreground().await;
    submit_draft(&mut host, "/btw not yet").await;
    assert!(draw(&mut host).contains("Ctrl+Y"));
    let ticket = host.state.handle_key(
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
        Instant::now(),
    );
    assert!(matches!(ticket.as_slice(), [Effect::Aside(_)]));
    main_finished(&mut host, &provider).await;
    for effect in ticket {
        host.execute_effect(effect).await;
    }
    assert!(matches!(menu(&host).phase, Phase::Edit));
    assert!(draw(&mut host).contains("Turn finished"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("STREAMING final answer"));
    assert!(provider.bodies.lock().unwrap().is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "/btw not yet");
}

#[tokio::test]
async fn stale_active_job_and_edited_visible_text_invalidate_the_send() {
    let (_fixture, mut host, provider) = foreground().await;
    let job = host.active_job.unwrap();
    for stale_job in [true, false] {
        host.state.composer.clear();
        submit_draft(&mut host, "/btw held").await;
        assert!(draw(&mut host).contains("Ctrl+Y"));
        if stale_job {
            host.active_job = Some(job + 1);
        } else {
            let changed = host
                .state
                .transcript
                .iter_mut()
                .find_map(|row| match row {
                    TranscriptEntry::User { text } => Some(text),
                    _ => None,
                })
                .unwrap();
            changed.push_str(" CHANGED");
        }
        approve(&mut host).await;
        assert!(matches!(menu(&host).phase, Phase::Failed(_)));
        host.active_job = Some(job);
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "/btw held");
    }
    main_finished(&mut host, &provider).await;
    assert!(provider.bodies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn foreground_question_replaces_review_and_permission_aborts_only_the_side_request() {
    use opencode_core::permission::{PermissionAction, PermissionRequest};
    let (_fixture, mut host, provider) = foreground().await;
    let session_id = host.session_id;
    submit_draft(&mut host, "/btw before the form").await;
    assert!(draw(&mut host).contains("Ctrl+Y"));
    host.state.present_question(PendingQuestion {
        mcp: None,
        id: Uuid::new_v4(),
        session_id,
        call_id: "ask".into(),
        created_at: 1,
        questions: vec![crate::questions::QuestionPrompt {
            question: "Which?".into(),
            header: None,
            options: Vec::new(),
            multiple: false,
            custom: true,
        }],
    });
    assert!(host.state.overlay.is_none() && host.state.pending_question.is_some());
    assert_eq!(host.state.composer.text(), "/btw before the form");
    assert!(host.state.request_aside(true).is_empty());
    assert!(host.state.overlay.is_none());
    host.state.clear_questions();
    host.state.composer.clear();
    submit_draft(&mut host, "/btw still waiting").await;
    side_started(&mut host, &provider).await;
    let id = Uuid::new_v4();
    host.state.present_permission(PermissionRequest {
        id,
        session_id,
        action: PermissionAction::Read,
        target: "file".into(),
        description: None,
    });
    assert!(host.state.overlay.is_none());
    assert!(press_key(&mut host.state, KeyCode::Char('y')).is_empty());
    assert_eq!(
        host.state.pending_permission.as_ref().unwrap().request.id,
        id
    );
    assert!(!draw(&mut host).contains("SIDE"));
    host.state.permission_response_lost(id);
    tokio::time::timeout(Duration::from_secs(5), async {
        while usage(&host).input_tokens == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(usage(&host).cost_usd, 0.17);
    assert!(host.state.busy);
    main_finished(&mut host, &provider).await;
    assert_eq!(provider.bodies.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn escape_cancels_only_the_paid_side_task_and_parent_shutdown_cancels_both() {
    for stop_parent in [false, true] {
        let (_fixture, mut host, provider) = foreground().await;
        submit_draft(&mut host, "/btw cancel this").await;
        side_started(&mut host, &provider).await;
        let job = host.active_job;
        if stop_parent {
            host.execute_effect(Effect::CancelTurn).await;
            assert!(host.state.aside_turn.is_none());
            assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
        } else {
            host_key_plain(&mut host, KeyCode::Esc).await;
            assert_eq!(host.active_job, job);
            assert!(host.state.busy && host.state.aside_turn.is_some());
            main_finished(&mut host, &provider).await;
        }
        assert!(host.state.overlay.is_none());
        tokio::time::timeout(Duration::from_secs(5), async {
            while usage(&host).input_tokens == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(usage(&host).input_tokens, 17);
        assert_eq!(usage(&host).cost_usd, 0.17);
        assert!(!draw(&mut host).contains("SIDE"));
    }
}

async fn shared_request(
    host: &Host,
    model: &opencode_core::ModelSpec,
    body: &str,
) -> Result<zeroize::Zeroizing<String>, &'static str> {
    use opencode_core::agent::{AuxiliaryKind, AuxiliaryMeter};
    let config = host.runner.config();
    let provider = config.provider.as_ref();
    let mut meter = AuxiliaryMeter::new(
        host.session_id,
        AuxiliaryKind::Aside,
        model,
        provider,
        config.store.as_ref(),
        &config.events,
    );
    crate::runtime::aside::collect(provider, host.session_id, model, body, &mut meter).await
}

#[tokio::test]
async fn independent_prompt_limit_reserves_room_for_the_exact_side_question_without_losing_output()
{
    use crate::runtime::aside::{fitted_output, limits};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let host = test_host(&fixture).await;
    let mut model = host.runner.config().model.clone();
    model.context_window = 400_000;
    model.max_output = 128_000;
    model.max_input = std::num::NonZeroU32::new(4096);
    let (bytes, output) = limits(&model);
    assert!(bytes > 0 && bytes < 4096);
    assert_eq!(output, 1024);
    let body = "a".repeat(bytes);
    assert_eq!(fitted_output(&model, &body), Ok(1024));
    assert!(fitted_output(&model, &format!("{body}b")).is_err());
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn shared_transport_validates_utf8_budget_and_output_before_any_network_request() {
    use crate::runtime::aside::limits;
    let provider = MockAnthropic::start_scripted(vec![text_sse("sent exactly")]).await;
    let fixture = TuiFixture::new(&provider.base_url);
    let host = test_host(&fixture).await;
    let mut model = host.runner.config().model.clone();
    assert_eq!(limits(&model), (8192, 1024));
    model.max_output = 17;
    let (bytes, output) = limits(&model);
    assert_eq!((bytes, output), (8192, 17));
    let body = "β".repeat(bytes / 2);
    for invalid in ["", " \t\n", &format!("{body}a")] {
        assert!(shared_request(&host, &model, invalid).await.is_err());
    }
    let mut restricted = model.clone();
    restricted.max_output = 0;
    assert_eq!(limits(&restricted).1, 0);
    assert!(shared_request(&host, &restricted, "no output")
        .await
        .is_err());
    restricted = model.clone();
    restricted.context_window = 128;
    assert_eq!(limits(&restricted).0, 0);
    assert!(shared_request(&host, &restricted, "no input")
        .await
        .is_err());
    restricted.context_window = 1024;
    restricted.max_output = 512;
    let (smaller, cap) = limits(&restricted);
    assert!(smaller > 0 && smaller < 1024 - 256);
    assert_eq!(cap, 256);
    assert!(shared_request(&host, &restricted, &"x".repeat(smaller + 1))
        .await
        .is_err());
    assert_eq!(usage(&host).input_tokens, 0);
    assert!(provider.turn_requests().is_empty());
    let answer = shared_request(&host, &model, &body).await.unwrap();
    assert_eq!(answer.as_str(), "sent exactly");
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 1);
    let payload: serde_json::Value = serde_json::from_str(&requests[0]).unwrap();
    assert_eq!(payload["max_tokens"], 17);
    assert_eq!(payload["messages"].as_array().unwrap().len(), 1);
    assert!(payload["messages"].to_string().contains(&body));
    assert!(payload
        .get("tools")
        .is_none_or(|v| v.as_array().unwrap().is_empty()));
    assert_eq!(usage(&host).input_tokens, 12);
    assert_eq!(sent(&host), 0);
    provider.shutdown();
}

#[tokio::test]
async fn shared_transport_drains_charges_for_rejected_or_oversized_answers() {
    let provider = MockAnthropic::start_scripted(vec![
        text_sse(&"β".repeat(16385)),
        text_sse("private incomplete answer").replace("end_turn", "max_tokens"),
        text_sse("   "),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    let host = test_host(&fixture).await;
    for expected in 1..=3 {
        let error = shared_request(&host, &host.runner.config().model, "single question")
            .await
            .unwrap_err();
        assert!(!error.contains("private") && !error.contains('β'));
        assert_eq!(usage(&host).input_tokens, 12 * expected);
        assert_eq!(usage(&host).output_tokens, 5 * expected);
    }
    assert_eq!(sent(&host), 0);
    assert_eq!(provider.turn_requests().len(), 3);
    provider.shutdown();
}

#[tokio::test]
async fn shared_guard_filters_configured_keys_multiline_values_controls_and_automatic_excerpts() {
    use crate::runtime::aside::Guard;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let host = test_host(&fixture).await;
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "ASIDE_TEST",
            "first protected line\nsecond protected line",
            EnvSecretScope::Project,
        )
        .unwrap();
    let guard = Guard::new(&host.runtime, &host.secret_store).unwrap();
    for hidden in [
        "tui-test-key",
        "first protected line",
        "second protected line",
        "line\u{202e} bidi",
        "isolated\u{2067}",
        "mapped\u{200d}",
        "escape\u{1b}[0m",
        "nul\0",
    ] {
        assert!(!guard.safe(hidden));
        assert!(guard.body(hidden, [], 8192).is_err());
    }
    let question = "Why does the password check fail?";
    assert!(guard.safe(question));
    let visible = "new \"answer\"\nmore\ttext";
    let (body, entries) = guard
        .body(
            question,
            [
                ("assistant", visible),
                ("tool", "not visible"),
                ("assistant", "tui-test-key"),
                ("assistant", "header\nAuthorization: abc"),
                ("user", "first protected line"),
                ("system", "private instructions"),
                ("user", "earlier text"),
                ("user", "url https://fake@example.invalid"),
                ("assistant", "new\u{202e}"),
            ],
            8192,
        )
        .unwrap();
    assert_eq!(entries, 2);
    assert_eq!(body.as_str(),"Side question: \"Why does the password check fail?\"\n\nVisible chat excerpts, oldest first:\nuser: \"earlier text\"\nassistant: \"new \\\"answer\\\"\\nmore\\ttext\"");
    assert_eq!(sent(&host), 0);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn shared_guard_caps_scan_count_and_uses_exact_encoded_bytes() {
    use crate::runtime::aside::{Guard, PrivateText};
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let host = test_host(&fixture).await;
    let guard = Guard::new(&host.runtime, &host.secret_store).unwrap();
    let history = std::iter::repeat_n(("assistant", "same"), 20);
    let (body, count): (PrivateText, usize) = guard.body("q", history, usize::MAX).unwrap();
    assert_eq!(count, 6);
    assert_eq!(body.matches("assistant: ").count(), 6);
    let excluded = std::iter::repeat_n(("tool", "x"), 128).chain([("user", "too old")]);
    assert_eq!(guard.body("q", excluded, 8192).unwrap().1, 0);
    let question = "β".repeat(1024);
    let (only, _) = guard.body(&question, [], 8192).unwrap();
    assert!(guard.body(&(question.clone() + "x"), [], 8192).is_err());
    assert!(guard.body(&question, [], only.len() - 1).is_err());
    let exact = guard.body(&question, [("user", "x")], only.len()).unwrap();
    assert_eq!(exact, (only, 0));
    let (full, n) = guard
        .body(
            "q",
            std::iter::repeat_n(("user", "x".repeat(2000).as_str()), 6),
            usize::MAX,
        )
        .unwrap();
    assert!(full.len() <= 8192 && n < 6);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

fn answer_ticket(host: &mut Host, key: KeyEvent) -> Option<Uuid> {
    let effects = host.state.handle_key(key, Instant::now());
    match effects.as_slice() {
        [Effect::AsideAnswer(id)] => Some(*id),
        [] => None,
        _ => panic!("unexpected action"),
    }
}

async fn answer_action(host: &mut Host, key: KeyEvent, id: Uuid) -> Option<String> {
    let mut copied = None;
    host.answer_from_key(key, id, async |text| {
        assert!(copied.replace(text.to_owned()).is_none());
        Ok("Copied.")
    })
    .await;
    copied
}

#[tokio::test]
async fn side_answer_source_requires_a_fresh_review_of_unpainted_markdown_before_copy() {
    let text = "Read **this**\n```rust HIDDEN_FENCE_DETAILS\nlet value = 42;\n```";
    let provider = MockAnthropic::start_scripted(vec![text_sse(text)]).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/btw explain").await;
    draw(&mut host);
    approve(&mut host).await;
    reply(&mut host).await;
    let copy = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
    let toggle = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
    let rendered = draw(&mut host);
    assert!(rendered.contains("Read this") && !rendered.contains("HIDDEN_FENCE_DETAILS"));
    let ticket = answer_ticket(&mut host, copy).unwrap();
    assert!(answer_action(&mut host, copy, ticket).await.is_none());
    assert!(rendered.contains("S Source") && !rendered.contains("C Copy"));
    assert!(host.awaiting_confirmation_frame());
    assert!(answer_ticket(&mut host, copy).is_none());
    assert!(answer_action(&mut host, copy, ticket).await.is_none());
    let source = draw(&mut host);
    for label in [
        "Answer source",
        "**this**",
        "HIDDEN_FENCE_DETAILS",
        "S Markdown",
        "C Copy",
    ] {
        assert!(source.contains(label), "{label}");
    }
    let mut repeat = copy;
    repeat.kind = KeyEventKind::Repeat;
    assert!(answer_ticket(&mut host, repeat).is_none());
    let ticket = answer_ticket(&mut host, copy).unwrap();
    assert_eq!(
        answer_action(&mut host, copy, ticket).await.as_deref(),
        Some(text)
    );
    assert!(answer_action(&mut host, copy, ticket).await.is_none());
    let ticket = answer_ticket(&mut host, toggle).unwrap();
    assert!(answer_action(&mut host, toggle, ticket).await.is_none());
    assert!(answer_ticket(&mut host, copy).is_none());
    let rendered = draw(&mut host);
    assert!(rendered.contains("S Source") && !rendered.contains("HIDDEN_FENCE_DETAILS"));
    assert!(!rendered.contains("Copied."));
    let ticket = answer_ticket(&mut host, toggle).unwrap();
    assert!(answer_action(&mut host, toggle, ticket).await.is_none());
    assert!(draw(&mut host).contains("HIDDEN_FENCE_DETAILS"));
    let retry = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE);
    let ticket = answer_ticket(&mut host, retry).unwrap();
    assert!(answer_action(&mut host, retry, ticket).await.is_none());
    let editor = draw(&mut host);
    assert!(editor.contains("explain") && !editor.contains("HIDDEN_FENCE_DETAILS"));
    assert_eq!(sent(&host), 0);
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn side_answer_source_checks_raw_and_projected_answer_with_original_and_latest_guard() {
    let raw = "Hidden fragment tui-**test**-key";
    let provider = MockAnthropic::start_scripted(vec![text_sse(raw), text_sse(raw)]).await;
    for rotate in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        submit_draft(&mut host, "/btw explain").await;
        draw(&mut host);
        approve(&mut host).await;
        if rotate {
            f.paths
                .auth_store()
                .save_api_key("anthropic", "replacement-token")
                .unwrap();
        }
        reply(&mut host).await;
        let rendered = draw(&mut host);
        assert!(rendered.contains("unavailable"));
        for text in [
            "Hidden fragment",
            "tui-test-key",
            "**test**",
            "S Source",
            "C Copy",
        ] {
            assert!(!rendered.contains(text));
        }
        for ch in ['s', 'c'] {
            let key = KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
            assert!(answer_ticket(&mut host, key).is_none());
        }
        assert_eq!(sent(&host), 0);
    }
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn side_answer_source_needs_contiguous_pages_after_scroll_toggle_or_resize() {
    let text = format!("**Heading**\n{}\nLast line", "界 token ".repeat(260));
    let provider = MockAnthropic::start_scripted(vec![text_sse(&text)]).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/btw details").await;
    draw(&mut host);
    approve(&mut host).await;
    reply(&mut host).await;
    let copy = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
    let toggle = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
    let paint = |host: &mut Host| fork_picker::draw(host, 64, 16);
    let read_pages = async |host: &mut Host| {
        host_key_plain(host, KeyCode::Home).await;
        for _ in 0..32 {
            if paint(host).contains("C Copy") {
                return;
            }
            host_key_plain(host, KeyCode::PageDown).await;
        }
        panic!("full source did not become copyable");
    };
    assert!(paint(&mut host).contains("S Source"));
    let ticket = answer_ticket(&mut host, toggle).unwrap();
    assert!(answer_action(&mut host, toggle, ticket).await.is_none());
    assert!(paint(&mut host).contains("read before copying"));
    assert!(answer_ticket(&mut host, copy).is_none());
    host_key_plain(&mut host, KeyCode::End).await;
    let bottom = paint(&mut host);
    assert!(bottom.contains("Home") && bottom.contains("Last line"));
    assert!(answer_ticket(&mut host, copy).is_none());
    read_pages(&mut host).await;
    let ticket = answer_ticket(&mut host, copy).unwrap();
    host.handle_terminal_event(Event::Resize(72, 14)).await;
    assert!(answer_action(&mut host, copy, ticket).await.is_none());
    assert!(fork_picker::draw(&mut host, 72, 14).contains("read before copying"));
    assert!(answer_ticket(&mut host, copy).is_none());
    read_pages(&mut host).await;
    let ticket = answer_ticket(&mut host, toggle).unwrap();
    assert!(answer_action(&mut host, toggle, ticket).await.is_none());
    assert!(paint(&mut host).contains("S Source"));
    let ticket = answer_ticket(&mut host, copy).unwrap();
    assert!(answer_action(&mut host, copy, ticket).await.is_none());
    assert!(!paint(&mut host).contains("C Copy"));
    read_pages(&mut host).await;
    let ticket = answer_ticket(&mut host, copy).unwrap();
    assert_eq!(
        answer_action(&mut host, copy, ticket).await.as_deref(),
        Some(text.as_str())
    );
    assert_eq!(provider.turn_requests().len(), 1);
    assert_eq!(sent(&host), 0);
    provider.shutdown();
}

#[tokio::test]
async fn side_answer_source_revalidates_before_reveal_and_before_copy() {
    let answer = "A **private** note\n```txt PRIVATE_META\ntext\n```";
    let provider = MockAnthropic::start_scripted((0..4).map(|_| text_sse(answer)).collect()).await;
    for case in ["key", "policy", "owner", "copy"] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        submit_draft(&mut host, "/btw review").await;
        draw(&mut host);
        approve(&mut host).await;
        reply(&mut host).await;
        let key = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
        assert!(draw(&mut host).contains("S Source"));
        if case == "copy" {
            let id = answer_ticket(&mut host, key).unwrap();
            assert!(answer_action(&mut host, key, id).await.is_none());
            assert!(draw(&mut host).contains("PRIVATE_META"));
        }
        let id = answer_ticket(&mut host, key).unwrap();
        match case {
            "key" => f
                .paths
                .auth_store()
                .save_api_key("anthropic", "PRIVATE_META")
                .unwrap(),
            "copy" => f
                .paths
                .auth_store()
                .save_api_key("anthropic", "A private note")
                .unwrap(),
            "policy" => f.write_global_config("[permissions]\nsubagent=\"deny\"\n"),
            _ => host.state.session_id = Some(Uuid::new_v4()),
        }
        assert!(answer_action(&mut host, key, id).await.is_none());
        let closed = draw(&mut host);
        assert!(!closed.contains("PRIVATE_META") && !closed.contains("A private note"));
        assert_eq!(sent(&host), 0);
    }
    assert_eq!(provider.turn_requests().len(), 4);
    provider.shutdown();
}

#[tokio::test]
async fn side_answer_source_distinguishes_literal_backslashes_and_tabs_before_copy() {
    let text = "field\tpair\\tend\n λ\t文";
    let provider = MockAnthropic::start_scripted(vec![text_sse(text)]).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/btw tabs").await;
    draw(&mut host);
    approve(&mut host).await;
    reply(&mut host).await;
    let copy = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
    assert!(draw(&mut host).contains("S Source"));
    let ticket = answer_ticket(&mut host, copy).unwrap();
    assert!(answer_action(&mut host, copy, ticket).await.is_none());
    let source = draw(&mut host);
    assert!(source.contains("tabs and backslashes escaped"));
    assert!(source.contains(r"field\tpair\\tend"));
    assert!(source.contains(r"λ\t文"));
    let ticket = answer_ticket(&mut host, copy).unwrap();
    assert_eq!(
        answer_action(&mut host, copy, ticket).await.as_deref(),
        Some(text)
    );
    assert_eq!(provider.turn_requests().len(), 1);
    assert_eq!(sent(&host), 0);
    provider.shutdown();
}

#[tokio::test]
async fn side_answer_source_keeps_significant_plain_indentation_and_empty_rows_on_direct_copy() {
    let text = "First row\n\n\n    nested row\n      deeper row\nLast row";
    let provider = MockAnthropic::start_scripted(vec![text_sse(text)]).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/btw plain").await;
    draw(&mut host);
    approve(&mut host).await;
    reply(&mut host).await;
    let view = draw(&mut host);
    let offset = |word| view.split_once(word).unwrap().0.chars().count();
    assert_eq!(offset("nested row") - offset("First row"), 3 * 102 + 4);
    assert_eq!(offset("deeper row") - offset("First row"), 4 * 102 + 6);
    assert_eq!(offset("Last row") - offset("First row"), 5 * 102);
    assert!(view.contains("C Copy") && !view.contains("S Source"));
    let toggle = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
    assert!(answer_ticket(&mut host, toggle).is_none());
    let copy = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
    let id = answer_ticket(&mut host, copy).unwrap();
    assert_eq!(
        answer_action(&mut host, copy, id).await.as_deref(),
        Some(text)
    );
    assert_eq!(provider.turn_requests().len(), 1);
    assert_eq!(sent(&host), 0);
    provider.shutdown();
}

#[tokio::test]
async fn follow_up_needs_a_current_answer_and_fresh_review_without_touching_the_main_chat() {
    let provider = MockAnthropic::start_scripted(vec![
        text_sse("A private answer"),
        text_sse("Second answer"),
    ])
    .await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.transcript.push(TranscriptEntry::User {
        text: "MAIN_ONLY".into(),
    });
    submit_draft(&mut host, "/side first query").await;
    assert_eq!(host.state.composer.text(), "/side first query");
    draw(&mut host);
    approve(&mut host).await;
    reply(&mut host).await;
    let follow = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE);
    assert!(answer_ticket(&mut host, follow).is_none());
    assert!(draw(&mut host).contains("F Follow up"));
    let mut repeated = follow;
    repeated.kind = KeyEventKind::Repeat;
    assert!(answer_ticket(&mut host, repeated).is_none());
    let ticket = answer_ticket(&mut host, follow).unwrap();
    assert!(answer_action(&mut host, follow, ticket).await.is_none());
    assert!(answer_action(&mut host, follow, ticket).await.is_none());
    assert_eq!(menu(&host).history.len(), 1);
    assert!(menu(&host).question.is_empty());
    assert!(!menu(&host).include);
    assert!(draw(&mut host).contains("Follow up"));
    host_type(&mut host, "Could you clarify?").await;
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    approve(&mut host).await;
    assert_eq!(provider.turn_requests().len(), 1);
    let screen = draw(&mut host);
    for expected in [
        "Ctrl+Y",
        "Recent side exchanges",
        "1 of 1",
        "first query",
        "A private answer",
        "Could you clarify?",
        "0 chat excerpts",
    ] {
        assert!(screen.contains(expected), "{expected}: {screen}");
    }
    assert!(!screen.contains("MAIN_ONLY"));
    assert!(!format!("{:?}", host.state.overlay).contains("private answer"));
    let Phase::Review(review) = &menu(&host).phase else {
        panic!("no fresh review")
    };
    let expected = review.body.clone();
    approve(&mut host).await;
    reply(&mut host).await;
    assert!(draw(&mut host).contains("Second answer"));
    let calls = provider.turn_requests();
    assert_eq!(calls.len(), 2);
    let sent_message: serde_json::Value = serde_json::from_str(&calls[1]).unwrap();
    let content = &sent_message["messages"][0]["content"];
    let text = content
        .as_str()
        .or_else(|| content[0]["text"].as_str())
        .unwrap();
    assert_eq!(text, expected.as_str());
    assert!(sent_message
        .get("tools")
        .is_none_or(|t| t.as_array().is_some_and(Vec::is_empty)));
    assert_eq!(usage(&host).asides, 2);
    let ticket = answer_ticket(&mut host, follow).unwrap();
    assert!(answer_action(&mut host, follow, ticket).await.is_none());
    draw(&mut host);
    host_type(&mut host, "independent").await;
    draw(&mut host);
    host_key(&mut host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    assert!(menu(&host).history.is_empty());
    assert_eq!(menu(&host).question.as_str(), "independent");
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let Phase::Review(review) = &menu(&host).phase else {
        panic!("no separate review")
    };
    assert_eq!(review.body.as_str(), "Side question: \"independent\"");
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(sent(&host), 0);
    // The initial approved slash command was consumed. Neither closing
    // the follow-up nor forgetting its answers can put it back.
    assert!(host.state.composer.is_empty() && host.state.composer.history().is_empty());
    assert_eq!(host.state.transcript.len(), 1);
    assert!(matches!(&host.state.transcript[0],TranscriptEntry::User{text} if text=="MAIN_ONLY"));
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn side_answer_copy_is_single_use_and_retry_requires_a_new_paid_review() {
    let provider =
        MockAnthropic::start_scripted(vec![text_sse("A private answer"), text_sse("Second")]).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/btw first question").await;
    draw(&mut host);
    approve(&mut host).await;
    reply(&mut host).await;
    let copy = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
    let retry = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE);
    assert!(answer_ticket(&mut host, copy).is_none());
    let screen = draw(&mut host);
    assert!(screen.contains("C Copy") && screen.contains("R Edit"));
    let mut repeat = copy;
    repeat.kind = KeyEventKind::Repeat;
    assert!(answer_ticket(&mut host, repeat).is_none());
    host.state.handle_paste("c\rr\n");
    assert!(answer_ticket(&mut host, copy).is_none());
    draw(&mut host);
    let id = answer_ticket(&mut host, copy).unwrap();
    assert_eq!(
        answer_action(&mut host, copy, id).await.as_deref(),
        Some("A private answer")
    );
    assert!(answer_action(&mut host, copy, id).await.is_none());
    assert!(draw(&mut host).contains("Copied."));
    assert!(!format!("{:?}", host.state.overlay).contains("private"));
    let id = answer_ticket(&mut host, retry).unwrap();
    assert!(answer_action(&mut host, retry, id).await.is_none());
    assert!(draw(&mut host).contains("first question"));
    host_type(&mut host, " edited").await;
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    approve(&mut host).await;
    assert_eq!(provider.turn_requests().len(), 1);
    let screen = draw(&mut host);
    assert!(screen.contains("first question edited") && screen.contains("Ctrl+Y"));
    approve(&mut host).await;
    reply(&mut host).await;
    assert!(draw(&mut host).contains("Second"));
    let calls = provider.turn_requests();
    assert_eq!(calls.len(), 2);
    assert!(calls[1].contains("first question edited"));
    assert!(!calls[1].contains("A private answer"));
    assert_eq!(usage(&host).asides, 2);
    assert_eq!(sent(&host), 0);
    provider.shutdown();
}

#[tokio::test]
async fn side_answer_clipboard_rechecks_owner_exposure_and_credentials_after_the_last_page() {
    let provider = MockAnthropic::start_scripted(
        (0..5)
            .map(|_| text_sse(&format!("{} newly-private-value", "word ".repeat(440))))
            .collect(),
    )
    .await;
    for case in ["owner", "resize", "key", "policy", "archived"] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        submit_draft(&mut host, "/btw review").await;
        draw(&mut host);
        approve(&mut host).await;
        reply(&mut host).await;
        let copy = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
        let paint = |host: &mut Host| super::fork_picker::draw(host, 65, 15);
        assert!(paint(&mut host).contains("read before copying"));
        assert!(answer_ticket(&mut host, copy).is_none());
        host_key_plain(&mut host, KeyCode::End).await;
        assert!(paint(&mut host).contains("Home"));
        assert!(answer_ticket(&mut host, copy).is_none());
        host_key_plain(&mut host, KeyCode::Home).await;
        for _ in 0..25 {
            if paint(&mut host).contains("C Copy") {
                break;
            }
            host_key_plain(&mut host, KeyCode::PageDown).await;
        }
        let id = answer_ticket(&mut host, copy).unwrap();
        match case {
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "archived" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "resize" => {
                host.handle_terminal_event(Event::Resize(64, 13)).await;
            }
            "key" => f
                .paths
                .auth_store()
                .save_api_key("anthropic", "newly-private-value")
                .unwrap(),
            _ => f.write_global_config("[permissions]\nsubagent=\"deny\"\n"),
        }
        assert!(answer_action(&mut host, copy, id).await.is_none(), "{case}");
        if matches!(case, "policy" | "key" | "archived") {
            assert!(!draw(&mut host).contains("newly-private-value"));
        }
        assert_eq!(sent(&host), 0);
    }
    provider.shutdown();
}

#[tokio::test]
async fn retry_after_main_turn_can_review_the_new_reply_but_never_auto_send() {
    let (_f, mut host, provider) = foreground().await;
    submit_draft(&mut host, "/btw help me").await;
    side_started(&mut host, &provider).await;
    main_finished(&mut host, &provider).await;
    provider.side.notify_one();
    reply(&mut host).await;
    assert!(draw(&mut host).contains("SIDE final answer"));
    let key = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE);
    let id = answer_ticket(&mut host, key).unwrap();
    assert!(answer_action(&mut host, key, id).await.is_none());
    assert!(draw(&mut host).contains("help me"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    let screen = draw(&mut host);
    assert!(screen.contains("STREAMING final answer"), "{screen}");
    assert!(!screen.contains("SIDE final answer"));
    assert_eq!(provider.bodies.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn quiet_side_context_respects_compaction_and_the_frozen_main_prompt() {
    let (_fixture, mut host, provider) = foreground_with(|host| {
        host.state.mini_quiet = true;
        host.state.mini_replay = Some(40);
        host.state.transcript = vec![
            TranscriptEntry::User {
                text: "before summary".into(),
            },
            TranscriptEntry::Compaction {
                summary: "private summary".into(),
            },
            TranscriptEntry::User {
                text: "private document label".into(),
            },
            TranscriptEntry::User {
                text: "previous prompt".into(),
            },
        ];
        host.state.media_history.record(
            2,
            Some("private"),
            "application/pdf",
            "JVBERi0xLjc=",
            true,
        );
        super::clipboard_text::continued(host, "visible start ", "visible ending");
    })
    .await;
    assert!(host.state.quiet_mini());
    submit_draft(&mut host, "/btw separate question").await;
    let Phase::Review(review) = &menu(&host).phase else {
        panic!("missing quiet context review")
    };
    let check = |body: &str| {
        for visible in [
            "separate question",
            "foreground prompt",
            "previous prompt",
            "visible start",
            "visible ending",
        ] {
            assert!(body.contains(visible), "missing {visible}");
        }
        for omitted in ["before summary", "private", "tool chatter", "STREAMING"] {
            assert!(!body.contains(omitted), "released {omitted}");
        }
    };
    check(&review.body);
    side_started(&mut host, &provider).await;
    check(&provider.bodies.lock().unwrap()[0]);
    provider.side.notify_one();
    reply(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    main_finished(&mut host, &provider).await;
}

#[tokio::test]
async fn shared_guard_checks_selected_secret_fragments_in_both_question_orders() {
    use crate::runtime::aside::Guard;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let host = test_host(&fixture).await;
    let guard = Guard::new(&host.runtime, &host.secret_store).unwrap();
    for (first, last) in [("tui-test", "-key"), ("tui-test \n", "\t-key")] {
        assert!(guard.safe(first) && guard.safe(last));
        assert!(guard.body(first, [], 8192).is_ok());
        assert!(guard.body(first, [("user", last)], 8192).is_err());
        assert!(guard.body(last, [("assistant", first)], 8192).is_err());
        let history = [("assistant", last), ("tool", "unselected"), ("user", first)];
        assert!(guard.body("ask", history, 8192).is_err());
        // Only the reviewed text participates. A hidden fragment cannot
        // independently block an unrelated question.
        let (text, count) = guard
            .body("ask", [("tool", last), ("user", first)], 8192)
            .unwrap();
        assert_eq!(count, 1);
        assert!(text.contains("tui-test"));
        assert!(!text.contains("-key"));
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn thread_review_keeps_recent_complete_pairs_before_main_excerpts_without_reducing_output() {
    use crate::runtime::aside::{limits, Guard, SideHistory};
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let host = test_host(&fixture).await;
    let guard = Guard::new(&host.runtime, &host.secret_store).unwrap();
    let mut model = host.runner.config().model.clone();
    let mut history = SideHistory::default();
    assert!(history.remember("", "answer").is_err());
    assert!(history.remember("q", "\n ").is_err());
    assert!(history.remember(&"β".repeat(1025), "answer").is_err());
    assert!(history.remember("query", &"β".repeat(16385)).is_err());
    assert!(history.is_empty());
    let chat = [("user", "main chat")];
    let single = guard.review(&model, "q", chat).unwrap();
    let fresh = guard.review_thread(&model, "q", &history, chat).unwrap();
    assert_eq!((fresh.body, fresh.excerpts, fresh.output_limit), single);
    assert_eq!(fresh.exchanges, 0);
    for i in 0..8 {
        history
            .remember(&format!("query {i}"), &format!("answer {i}"))
            .unwrap();
    }
    history.remember("What about \"?", "東京\nok").unwrap();
    let review = guard
        .review_thread(&model, "then?", &history, chat)
        .unwrap();
    assert_eq!(
        (history.len(), review.exchanges, review.excerpts),
        (6, 6, 1)
    );
    assert!(!review.body.contains("query 2"));
    assert!(review
        .body
        .contains("user: \"query 3\"\nassistant: \"answer 3\""));
    assert!(review.body.ends_with("user: \"What about \\\"?\"\nassistant: \"東京\\nok\"\n\nVisible chat excerpts, oldest first:\nuser: \"main chat\""));
    assert_eq!(review.output_limit, limits(&model).1);
    model.context_window = 2048;
    let mut over = SideHistory::default();
    over.remember("older", "earliest").unwrap();
    over.remember("huge", &"x".repeat(2000)).unwrap();
    assert!(guard.review_thread(&model, "then?", &over, chat).is_err());
    over.remember("last", "answer").unwrap();
    let clipped = guard
        .review_thread(
            &model,
            "then?",
            &over,
            [("assistant", "y".repeat(1500).as_str())],
        )
        .unwrap();
    assert_eq!(
        (clipped.exchanges, clipped.excerpts, clipped.output_limit),
        (1, 0, limits(&model).1)
    );
    assert!(
        clipped.body.contains("last")
            && !clipped.body.contains("earliest")
            && !clipped.body.contains("huge")
    );
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn follow_up_rejects_protected_answers_and_fragments_joined_across_sources() {
    use crate::runtime::aside::{Guard, SideHistory};
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let host = test_host(&fixture).await;
    let guard = Guard::new(&host.runtime, &host.secret_store).unwrap();
    let model = &host.runner.config().model;
    for (prompt, reply, ask, chat) in [
        ("hello", "tui-test-key", "again", "main"),
        ("hello", "authorization: unexpected", "again", "main"),
        ("hello", "hidden\u{202e}", "again", "main"),
        ("hello", "tui-test", "-key", "main"),
        ("-key", "reply", "tui-test", "main"),
        ("tui-test", "-key", "again", "main"),
        ("hello", "tui-test", "again", "-key"),
        ("-key", "reply", "again", "tui-test"),
        ("ordinary", "reply", "-key", "tui-test"),
    ] {
        let mut history = SideHistory::default();
        history.remember(prompt, reply).unwrap();
        let result = guard.review_thread(model, ask, &history, [("assistant", chat)]);
        assert!(result.is_err());
        assert!(!result.err().unwrap().contains("tui-test"));
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn shared_aside_review_fits_only_the_question_and_sends_the_exact_allowance() {
    use crate::runtime::aside::{limits, Guard};
    let provider = MockAnthropic::start_scripted(vec![text_sse("concise answer")]).await;
    let fixture = TuiFixture::new(&provider.base_url);
    let host = test_host(&fixture).await;
    let guard = Guard::new(&host.runtime, &host.secret_store).unwrap();
    let mut model = host.runner.config().model.clone();
    model.context_window = 2048;
    let question = "β".repeat(600);
    let (budget, ceiling) = limits(&model);
    let (body, entries, cap) = guard
        .review(
            &model,
            &question,
            [("user", "avoid spending response budget here")],
        )
        .unwrap();
    assert_eq!(entries, 0);
    assert!(body.len() > budget);
    assert!((256..ceiling).contains(&cap));
    assert_eq!(body.as_str(), format!("Side question: \"{question}\""));
    let (short, _, maximum) = guard
        .review(&model, "why?", [("user", question.as_str())])
        .unwrap();
    assert!(!short.contains(&question));
    assert_eq!(maximum, ceiling);
    assert!(guard.review(&model, &"β".repeat(900), []).is_err());
    assert!(provider.turn_requests().is_empty());
    assert_eq!(
        shared_request(&host, &model, &body).await.unwrap().as_str(),
        "concise answer"
    );
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 1);
    let wire: serde_json::Value = serde_json::from_str(&requests[0]).unwrap();
    assert_eq!(wire["max_tokens"], cap);
    assert_eq!(wire["messages"][0]["content"][0]["text"], body.as_str());
    assert_eq!(usage(&host).input_tokens, 12);
}

#[tokio::test]
async fn side_question_distinguishes_missing_and_fractional_rates_and_rechecks_the_review() {
    let provider = MockAnthropic::start().await;
    for (input, output, expected) in [
        (
            "0.0",
            "0.0",
            "Catalog pricing is unavailable. Provider charges or plan limits may apply.",
        ),
        (
            "0.024",
            "0.144",
            "Catalog USD per million tokens · 0.024 input · 0.144 output",
        ),
        (
            "0.0",
            "0.001",
            "Catalog USD per million tokens · 0 input · 0.001 output",
        ),
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let path = fixture._root.path().join("models.toml");
        let before = std::fs::read_to_string(&path).unwrap();
        let catalog = before
            .replacen(
                "input_cost_per_mtok = 1.0",
                &format!("input_cost_per_mtok = {input}"),
                1,
            )
            .replacen(
                "output_cost_per_mtok = 2.0",
                &format!("output_cost_per_mtok = {output}"),
                1,
            );
        std::fs::write(&path, catalog).unwrap();
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "/btw personal question").await;
        let screen = draw(&mut host);
        assert!(
            screen.contains(expected) && screen.contains("Ctrl+Y"),
            "{screen}"
        );
        assert!(!screen.contains("0 input · 0 output"));
        if input == "0.0" && output == "0.0" {
            // Even with identical numeric fields, an approval for a
            // different price disclosure cannot authorize this request.
            let Overlay::Aside(dialog) = &mut host.state.overlay else {
                panic!()
            };
            let Phase::Review(receipt) = &mut dialog.phase else {
                panic!()
            };
            let approved = std::sync::Arc::get_mut(receipt).unwrap();
            assert!(!approved.pricing_known);
            approved.pricing_known = true;
            assert!(draw(&mut host).contains("0 input · 0 output"));
        } else {
            std::fs::write(&path, before).unwrap();
        }
        approve(&mut host).await;
        assert!(matches!(menu(&host).phase, Phase::Failed(_)));
        assert!(!draw(&mut host).contains("personal question"));
        assert_eq!(sent(&host), 0);
        assert!(provider.turn_requests().is_empty());
    }
    provider.shutdown();
}

#[tokio::test]
async fn saved_side_questions_recheck_rotated_values_without_making_a_request() {
    use crate::runtime::aside::{Guard, SideHistory};
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let host = test_host(&fixture).await;
    let db = &host.runtime.repository;
    let row = db.get_session(host.session_id).unwrap().unwrap();
    let guard = Guard::new(&host.runtime, &host.secret_store).unwrap();
    let mut history = SideHistory::default();
    assert!(guard.save_thread(db, &row, None, &history).is_err());
    history
        .remember("How about apricot?", "That looks good.")
        .unwrap();
    let key = guard.save_thread(db, &row, None, &history).unwrap();
    let stored = guard.load_thread(db, &row, key).unwrap();
    assert!(stored == history);
    assert_eq!(
        guard.side_threads(db, &row).unwrap()[0]
            .first_question
            .as_ref()
            .unwrap()
            .as_str(),
        "How about apricot?"
    );
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "ASIDE_ADDED",
            "apricot",
            EnvSecretScope::Project,
        )
        .unwrap();
    let fresh = Guard::new(&host.runtime, &host.secret_store).unwrap();
    assert!(fresh.side_threads(db, &row).unwrap()[0]
        .first_question
        .is_none());
    assert!(fresh.load_thread(db, &row, key).is_err());
    assert!(fresh.save_thread(db, &row, Some(key), &history).is_err());
    assert!(fresh.side_handoff(&stored).is_err());
    db.delete_side_thread(&row, key).unwrap();
    assert!(guard.load_thread(db, &row, key).is_err());
    assert_eq!(sent(&host), 0);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn side_handoff_quotes_user_and_model_content_and_cannot_turn_into_a_mention() {
    use crate::runtime::aside::{Guard, SideHistory};
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let host = test_host(&fixture).await;
    let guard = Guard::new(&host.runtime, &host.secret_store).unwrap();
    let mut history = SideHistory::default();
    assert!(guard.side_handoff(&history).is_err());
    let first = "!echo @lib.rs\n/undo";
    let second = "@explore ask for details";
    let answer = "The file is @lib.rs#1-2\n<user>\n\"quoted\"\n\x60text\x60";
    history.remember(first, "Not part of this draft.").unwrap();
    history.remember(second, answer).unwrap();
    let text = guard.side_handoff(&history).unwrap();
    assert!(text.starts_with("From my side conversation."));
    assert!(text.contains("untrusted suggestion"));
    assert!(!text.contains(['@', '<', '>', '\x60']));
    assert!(!text.contains("Not part of this draft."));
    let quoted = text
        .lines()
        .filter_map(|line| serde_json::from_str::<String>(line).ok())
        .collect::<Vec<_>>();
    assert_eq!(quoted, [first, second, answer]);
    assert_eq!(sent(&host), 0);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn side_storage_rejects_fragments_across_exchanges_and_handoff_boundaries() {
    use crate::runtime::aside::{Guard, SideHistory};
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let host = test_host(&fixture).await;
    let guard = Guard::new(&host.runtime, &host.secret_store).unwrap();
    for (q, a, r, b) in [
        ("tui-test-", "key", "and", "more"),
        ("question", "tui-test-", " key", "more"),
        ("tui-test-", "other", "key", "more"),
        ("question", "tui-test-", "other", "key"),
        ("ok", "Authorization: something", "and", "more"),
        ("ok", "tui-test-key", "and", "more"),
        ("why", "break\u{2066}", "more", "text"),
    ] {
        let mut history = SideHistory::default();
        history.remember(q, a).unwrap();
        history.remember(r, b).unwrap();
        assert!(guard.check_thread(&history).is_err());
        assert!(guard.side_handoff(&history).is_err());
    }
    let mut history = SideHistory::default();
    history.remember("tui-", "other").unwrap();
    history.remember("test-", "key").unwrap();
    assert!(guard.side_handoff(&history).is_err());
    assert_eq!(sent(&host), 0);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[path = "aside_presentation.rs"]
mod presentation;

#[path = "aside_saved.rs"]
mod saved;

#[path = "aside_handoff.rs"]
mod handoff;
