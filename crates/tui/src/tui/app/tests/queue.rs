use super::*;
use crossterm::event::KeyEventKind;
use opencode_core::permission::{PermissionAction, PermissionRequest};
use opencode_core::SnapshotManager;

fn display(host: &mut Host, width: u16, height: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn repeat(host: &mut Host, code: KeyCode) {
    let key = KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(host.state.handle_key(key, Instant::now()).is_empty());
}

fn waiting(host: &Host) -> Vec<&str> {
    host.state
        .queued()
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect()
}

async fn complete(host: &mut Host) {
    let done = synthetic_turn(host, TurnStopReason::Completed);
    host.handle_background(done).await;
}

async fn physical_key(host: &mut Host, code: KeyCode, modifiers: KeyModifiers) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, modifiers)))
        .await;
}

async fn recover_shortcut(host: &mut Host) {
    physical_key(host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
    physical_key(host, KeyCode::Char('s'), KeyModifiers::NONE).await;
}

const THINKING_PROMPT: &str = "reconsider this unsent answer";

async fn interrupt_real_stream(
    mini: Option<usize>,
    case: &str,
) -> (MockAnthropic, TuiFixture, Host, Vec<Message>) {
    let answered = case == "answered";
    let (release, pause) = tokio::sync::oneshot::channel();
    let start = text_sse("not reached");
    let mut prefix = start
        .split_once("event: content_block_start")
        .unwrap()
        .0
        .to_owned();
    prefix += &sse(
        "content_block_start",
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
    );
    prefix += &sse(
        "content_block_delta",
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"PRIVATE_REASONING"}}),
    );
    prefix += &sse(
        "content_block_stop",
        json!({"type":"content_block_stop","index":0}),
    );
    if answered {
        prefix += &sse(
            "content_block_start",
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":"visible reply"}}),
        );
        prefix += &sse(
            "content_block_stop",
            json!({"type":"content_block_stop","index":1}),
        );
    }
    let offset = prefix.len();
    prefix += &start[start.find("event: message_delta").unwrap()..];
    let mock =
        MockAnthropic::scripted_stream(vec![prefix], None, false, Some((offset, pause))).await;
    let fixture = TuiFixture::new(&mock.base_url);
    let mut options = fixture.options();
    options.mini_replay = mini;
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let mut host = Host::new(runtime, options).unwrap();
    let id = host.session_id;
    host.rename_session(id, "Interrupted".to_owned());
    host_type(&mut host, THINKING_PROMPT).await;
    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let event = host.events.recv().await.unwrap();
            let ready = if answered {
                matches!(event, AgentEvent::TextDelta { .. })
            } else {
                matches!(event, AgentEvent::ReasoningDelta { .. })
            };
            host.handle_agent_event(event);
            if ready {
                break;
            }
        }
    })
    .await
    .unwrap();
    match case {
        "owner before cancel" => host.checkout_owner = Arc::new(()),
        "queue before cancel" => host.state.followups.pause(),
        _ => {}
    }
    if mini.is_some() {
        physical_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    } else {
        physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
    }
    match case {
        "owner before settlement" => host.checkout_owner = Arc::new(()),
        "queue before settlement" => host.state.followups.pause(),
        _ => {}
    }
    let result = next_turn(&mut host).await;
    let _ = release.send(());
    assert_eq!(result.reason, TurnStopReason::Cancelled);
    let saved = host.runtime.repository.load_messages(id).unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(result.final_message_id, Some(saved[1].id));
    assert!(
        matches!(&saved[1].parts[0],MessagePart::Reasoning{text,..} if text=="PRIVATE_REASONING")
    );
    assert_eq!(
        result.final_text.as_deref(),
        answered.then_some("visible reply")
    );
    (mock, fixture, host, saved)
}

#[tokio::test]
async fn interrupted_reasoning_only_stream_offers_a_reviewed_fork_without_changing_the_original() {
    for mini in [None, Some(20)] {
        let (provider, _fixture, mut host, saved) = interrupt_real_stream(mini, "unchanged").await;
        let source = host.session_id;
        let stopped = display(&mut host, 110, 28);
        assert!(
            stopped.contains("Ctrl+X S"),
            "missing recovery after a persisted reasoning-only message"
        );
        recover_shortcut(&mut host).await;
        let Overlay::Fork(menu) = &host.state.overlay else {
            panic!("expected a review")
        };
        assert_eq!(menu.rows.len(), 1);
        assert_eq!(menu.preview.as_ref().unwrap().before, Some(saved[0].id));
        assert!(menu.interruption.is_none() && menu.undo.is_none());
        physical_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
        assert_eq!(host.session_id, source);
        let frame = display(&mut host, 110, 28);
        assert!(frame.contains("Ctrl+Y fork"));
        physical_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
        assert_ne!(host.session_id, source);
        assert_eq!(host.state.composer.text(), THINKING_PROMPT);
        assert_eq!(
            host.runtime.repository.load_messages(source).unwrap(),
            saved
        );
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(host.active_job.is_none());
        assert_eq!(provider.turn_requests().len(), 1);
        host.runtime.shutdown().await;
        provider.shutdown();
    }
}

#[tokio::test]
async fn interrupted_reasoning_rejects_an_answer_or_a_changed_or_dismissed_review() {
    for (i, case) in [
        "answered",
        "owner before cancel",
        "queue before cancel",
        "owner before settlement",
        "queue before settlement",
        "prefix in review",
        "edited",
        "new owner",
        "new epoch",
        "new turn",
        "stale tail",
        "changed assistant",
        "changed owner in review",
        "edited in review",
        "new row in review",
        "changed receipt in review",
        "queue in review",
        "permission in review",
        "alternate actor",
        "dismiss in review",
    ]
    .into_iter()
    .enumerate()
    {
        let (provider, _fixture, mut host, saved) =
            interrupt_real_stream((i % 2 == 0).then_some(20), case).await;
        let session = host.session_id;
        let menu = case.ends_with("in review");
        if menu {
            recover_shortcut(&mut host).await;
            let page = display(&mut host, 112, 28);
            assert!(page.contains("Ctrl+Y fork"));
            assert!(!page.contains("Ctrl+U review undo"));
            recovery_key(&mut host, 'u').await;
            assert!(matches!(&host.state.overlay,Overlay::Fork(menu) if menu.undo.is_none()));
            display(&mut host, 112, 28);
        }
        match case {
            "answered"
            | "owner before cancel"
            | "queue before cancel"
            | "owner before settlement"
            | "queue before settlement" => assert!(host.interrupted_prompt.is_none(), "{case}"),
            "prefix in review" => host.state.rewind_window.include(&saved[..1]),
            "edited" | "edited in review" => host.state.composer.set_text("edited afterwards"),
            "new owner" | "changed owner in review" => host.checkout_owner = Arc::new(()),
            "new epoch" => host.state.transcript_epoch += 1,
            "new turn" => {
                host_type(&mut host, "new turn").await;
                physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
                assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
            }
            "stale tail" | "new row in review" => {
                host.runtime
                    .repository
                    .append_message(&Message::text(
                        session,
                        Role::User,
                        "additional prompt",
                        opencode_core::now_millis(),
                    ))
                    .unwrap();
            }
            "changed assistant" | "changed receipt in review" => {
                let mut changed = saved[1].clone();
                changed.parts = vec![MessagePart::text("later answer")];
                host.runtime.repository.upsert_message(&changed).unwrap();
            }
            "queue in review" => host.state.followups.pause(),
            "alternate actor" => host.state.active_agent = Some("different owner".into()),
            "permission in review" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: session,
                action: PermissionAction::Read,
                target: "note.txt".into(),
                description: None,
            }),
            "dismiss in review" => physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await,
            _ => unreachable!(),
        }
        let original = host.runtime.repository.load_messages(session).unwrap();
        let draft = host.state.composer.text();
        if menu {
            recovery_key(&mut host, 'y').await;
        } else {
            recover_shortcut(&mut host).await;
            assert!(!matches!(host.state.overlay, Overlay::Fork(_)), "{case}");
        }
        assert_eq!(host.session_id, session, "{case}");
        assert_eq!(host.session_rows().unwrap().0.len(), 1, "{case}");
        assert_eq!(host.state.composer.text(), draft, "{case}");
        assert_eq!(
            host.runtime.repository.load_messages(session).unwrap(),
            original,
            "{case}"
        );
        assert_eq!(
            provider.turn_requests().len(),
            1 + usize::from(case == "new turn"),
            "{case}"
        );
        host.runtime.shutdown().await;
        provider.shutdown();
    }
}

struct PausedAfterCharge(Arc<tokio::sync::Notify>);

#[async_trait::async_trait]
impl opencode_core::Provider for PausedAfterCharge {
    fn name(&self) -> &str {
        "anthropic"
    }

    async fn stream(
        &self,
        _: opencode_core::CompletionRequest,
    ) -> Result<opencode_core::ProviderStream, opencode_core::ProviderError> {
        use opencode_core::{StreamChunk, TokenUsage};
        let prefix = futures::stream::iter([
            Ok(StreamChunk::Usage(TokenUsage {
                input_tokens: 53,
                output_tokens: 2,
                ..Default::default()
            })),
            Ok(StreamChunk::ProviderCharge { usd: 0.002 }),
        ]);
        let arrived = self.0.clone();
        let pause = futures::stream::once(async move {
            arrived.notify_one();
            std::future::pending().await
        });
        Ok(Box::pin(futures::StreamExt::chain(prefix, pause)))
    }
}

#[tokio::test]
async fn interrupted_charge_only_matches_the_visible_prefix_and_keeps_billing_in_the_original() {
    for (mini, dirty) in [
        (None, false),
        (Some(2), false),
        (None, true),
        (Some(2), true),
    ] {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut options = fixture.options();
        options.mini_replay = mini;
        let mut runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let arrived = Arc::new(tokio::sync::Notify::new());
        runtime.provider = Arc::new(PausedAfterCharge(arrived.clone()));
        let mut host = Host::new(runtime, options).unwrap();
        let source = host.session_id;
        host.rename_session(source, "Interrupted charge".to_owned());
        let prior = [
            Message::text(source, Role::User, "HIDDEN_EARLIER", 10),
            Message::text(source, Role::Assistant, "earlier reply", 11),
            Message::text(source, Role::User, "visible", 12),
            Message::text(source, Role::Assistant, "last answer", 13),
        ];
        let repo = host.runtime.repository.clone();
        for row in &prior {
            repo.append_message(row).unwrap();
        }
        let owner = repo.get_session(source).unwrap().unwrap();
        host.state
            .begin_session(&owner, &prior[if mini.is_some() { 2 } else { 0 }..]);
        host_type(&mut host, THINKING_PROMPT).await;
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        tokio::time::timeout(Duration::from_secs(8), arrived.notified())
            .await
            .unwrap();
        if dirty {
            // A second client updates a displayed earlier row while this
            // response is still open. The tail itself remains identical.
            let mut changed = prior[3].clone();
            changed.parts = vec![MessagePart::text("changed elsewhere")];
            repo.upsert_message(&changed).unwrap();
        }
        physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
        let rows = repo.load_messages(source).unwrap();
        assert_eq!(rows.len(), 6);
        assert!(matches!(rows[5].parts.as_slice(), [MessagePart::StepMeta {
            input_tokens:53,output_tokens:2,cost_usd,..}] if *cost_usd==0.002));
        recover_shortcut(&mut host).await;
        if dirty {
            assert!(!matches!(host.state.overlay, Overlay::Fork(_)));
            assert_eq!(host.session_id, source);
            assert!(host.state.composer.is_empty());
        } else {
            let page = display(&mut host, 110, 28);
            assert!(page.contains("Ctrl+Y fork"));
            assert!(!page.contains("Ctrl+U review undo"));
            assert!(!page.contains("HIDDEN_EARLIER"));
            recovery_key(&mut host, 'y').await;
            assert_ne!(host.session_id, source);
            assert_eq!(host.state.composer.text(), THINKING_PROMPT);
            let copied = repo.load_messages(host.session_id).unwrap();
            assert_eq!(copied.len(), prior.len());
            for (copy, original) in copied.iter().zip(&prior) {
                assert_eq!(copy.parts, original.parts);
                assert_ne!(copy.id, original.id);
            }
        }
        assert_eq!(repo.load_messages(source).unwrap(), rows);
        assert!(host.active_job.is_none() && endpoint.turn_requests().is_empty());
        host.runtime.shutdown().await;
        endpoint.shutdown();
    }
}

const MEDIA_PROMPT: &str = "compare these Ω details";
const INTERRUPTED_PDF: &[u8] = b"%PDF-1.7\nsaved PDF contents\n%%EOF";
const INTERRUPTED_IMAGE: &[u8] = b"\x89PNG\r\n\x1a\nsaved image contents";

async fn interrupt_with_files(
    mini: Option<usize>,
    text: &str,
    case: &str,
) -> (MockAnthropic, TuiFixture, Host, Vec<Message>) {
    let (arrived, started) = tokio::sync::oneshot::channel();
    let (release, hold) = tokio::sync::oneshot::channel();
    let mock = MockAnthropic::start_with_gate(Vec::new(), Some((arrived, hold))).await;
    let fixture = TuiFixture::new(&mock.base_url);
    let mut options = fixture.options();
    options.mini_replay = mini;
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let mut host = Host::new(runtime, options).unwrap();
    let id = host.session_id;
    host.rename_session(id, "Private files".into());
    host.state.view.fold_prompts = case == "folded";
    let inline = case == "inline";
    if inline {
        host.state.view.image_previews = false;
    }
    let image = if case == "clipped" {
        "long-private-image-label-that-cannot-possibly-fit-inside-one-narrow-terminal-file-column.png"
    } else {
        "diagram.png"
    };
    for (name, data) in [(image, INTERRUPTED_IMAGE), ("review.pdf", INTERRUPTED_PDF)] {
        let path = fixture.workspace.join(name);
        std::fs::write(&path, data).unwrap();
        let previous = host.state.pending_files.batch_id();
        host.state.pending_files.append(&path).unwrap();
        if inline {
            host.state.staged_append(id, previous, false);
        }
    }
    if !text.is_empty() {
        host.state.composer.set_text(text);
    }
    let frame = display(&mut host, 116, 28);
    if text.is_empty() && case != "unpainted" {
        host.paint_paste_labels(ratatui::layout::Size::new(116, 28));
        if inline {
            assert!(frame.contains("[Image 1]") && frame.contains("[PDF 2]"));
        } else if case == "clipped" {
            assert!(!frame.contains(image));
        } else {
            assert!(frame.contains(image) && frame.contains("review.pdf"));
        }
        match case {
            "stale editor" => host.state.composer.set_text(""),
            "stale batch" => {
                let _ = host.state.pending_files.take();
                for name in [image, "review.pdf"] {
                    host.state
                        .pending_files
                        .append(&fixture.workspace.join(name))
                        .unwrap();
                }
            }
            "stale checkout" => host.checkout_owner = Arc::new(()),
            "resize before enter" => {
                host.handle_terminal_event(Event::Resize(95, 22)).await;
            }
            _ => {}
        }
    }
    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    tokio::time::timeout(Duration::from_secs(9), started)
        .await
        .unwrap()
        .unwrap();
    let saved = host.runtime.repository.load_messages(id).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].parts.len(), 2 + usize::from(!text.is_empty()));
    // Neither an inaccessible file nor a replacement with the same label
    // may affect the bytes restored from the original row.
    std::fs::remove_file(fixture.workspace.join(image)).unwrap();
    std::fs::write(fixture.workspace.join("review.pdf"), b"unrelated").unwrap();
    match case {
        "pre checkout" => host.checkout_owner = Arc::new(()),
        "provisional tool" => host.handle_agent_event(AgentEvent::ToolInputProgress {
            session_id: id,
            message_id: Uuid::new_v4(),
            pending_calls: 1,
            argument_bytes: 3,
        }),
        "reasoning" => host.handle_agent_event(AgentEvent::ReasoningDelta {
            session_id: id,
            message_id: Uuid::new_v4(),
            delta: "private".to_owned(),
        }),
        _ => {}
    }
    if mini.is_some() {
        recovery_key(&mut host, 'c').await;
    } else {
        physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
    }
    if case == "post checkout" {
        host.checkout_owner = Arc::new(());
    }
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
    let _ = release.send(());
    assert_eq!(host.runtime.repository.load_messages(id).unwrap(), saved);
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    (mock, fixture, host, saved)
}

#[tokio::test]
async fn interrupted_media_forks_only_the_reviewed_sqlite_bytes_never_the_source_files() {
    for mini in [None, Some(20)] {
        let (mock, _fixture, mut host, saved) =
            interrupt_with_files(mini, MEDIA_PROMPT, "unchanged").await;
        let source = host.session_id;
        assert!(display(&mut host, 112, 28).contains("Ctrl+X S"));
        recover_shortcut(&mut host).await;
        recovery_key(&mut host, 'y').await;
        assert_eq!(host.session_id, source);
        let frame = display(&mut host, 112, 28);
        for label in [
            MEDIA_PROMPT,
            "Image · diagram.png",
            "PDF · review.pdf",
            "Ctrl+Y fork",
        ] {
            assert!(frame.contains(label), "{label}");
        }
        for hidden in [
            "Ctrl+U",
            "R reuse",
            "iVBOR",
            "JVBER",
            "saved image contents",
            "saved PDF contents",
        ] {
            assert!(!frame.contains(hidden));
        }
        recovery_key(&mut host, 'u').await;
        physical_key(&mut host, KeyCode::Char('r'), KeyModifiers::NONE).await;
        recovery_key(&mut host, 'd').await;
        assert!(!host.state.has_files() && host.state.composer.is_empty());
        assert!(
            matches!(&host.state.overlay,Overlay::Fork(menu) if menu.recovery_ready() && menu.undo.is_none())
        );
        recovery_key(&mut host, 'y').await;
        assert_ne!(host.session_id, source);
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert_eq!(host.state.composer.text(), MEDIA_PROMPT);
        assert!(!host.state.composer.plain_queue_input());
        assert_eq!(
            host.state.file_labels().collect::<Vec<_>>(),
            [("image", "diagram.png"), ("PDF", "review.pdf")]
        );
        let mut files = host.state.pending_files.iter();
        assert!(
            matches!(files.next(),Some(opencode_core::agent::UserAttachment::Image(file)) if file.data==opencode_core::encode_base64(INTERRUPTED_IMAGE))
        );
        assert!(
            matches!(files.next(),Some(opencode_core::agent::UserAttachment::Document(file)) if file.data==opencode_core::encode_base64(INTERRUPTED_PDF))
        );
        assert_eq!(
            host.runtime.repository.load_messages(source).unwrap(),
            saved
        );
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
        assert!(host.active_job.is_none() && host.turn_redo.is_none());
        assert_eq!(mock.turn_requests().len(), 1);
        host.runtime.shutdown().await;
        mock.shutdown();
    }
}

#[tokio::test]
async fn interrupted_media_stays_closed_for_hidden_replaced_or_sensitive_inputs() {
    for (i, case) in [
        "pre checkout",
        "post checkout",
        "mention",
        "skill",
        "command",
        "shell",
        "folded",
        "private prompt",
        "private filename",
        "reasoning",
        "provisional tool",
        "stale transcript",
        "new assistant",
        "changed model",
        "permissions",
        "changed bytes",
        "invalid bytes",
        "wrong role",
        "wrong timestamp",
        "typed caption",
    ]
    .into_iter()
    .enumerate()
    {
        let text = match case {
            "mention" => "ask @assistant about the files",
            "skill" => "run $review on these files",
            "command" => "line one\n  /run not a command",
            "shell" => "line one\n\t!not a shell",
            "folded" => "a\nb\nc\nd\ne\nf\ng\nh\ni",
            _ => MEDIA_PROMPT,
        };
        let (mock, f, mut host, saved) =
            interrupt_with_files((i % 2 == 0).then_some(20), text, case).await;
        let id = host.session_id;
        let repo = host.runtime.repository.clone();
        match case {
            "private prompt" | "private filename" => f
                .paths
                .auth_store()
                .save_api_key(
                    "anthropic",
                    if case == "private prompt" {
                        "these"
                    } else {
                        "diagram.png"
                    },
                )
                .unwrap(),
            "permissions" => f.write_global_config("[permissions]\nread=\"deny\"\n"),
            "stale transcript" => host.state.transcript_epoch += 1,
            "changed model" => host.state.model_id = "another model".into(),
            "typed caption" => {
                let caption=host.state.transcript.iter_mut().find(|entry|matches!(entry, TranscriptEntry::User{text}if text.contains("diagram.png"))).unwrap();
                *caption = TranscriptEntry::User {
                    text: "[image: other.png]".into(),
                };
            }
            "changed bytes" | "invalid bytes" | "wrong role" | "wrong timestamp" => {
                let mut row = saved[0].clone();
                if case == "wrong role" {
                    row.role = Role::Assistant;
                } else if case == "wrong timestamp" {
                    row.created_at += 1;
                } else if let MessagePart::Image { data, .. } = &mut row.parts[1] {
                    *data = if case == "changed bytes" {
                        opencode_core::encode_base64(b"\x89PNG\r\n\x1a\nnew")
                    } else {
                        "invalid".into()
                    };
                }
                repo.upsert_message(&row).unwrap();
            }
            "new assistant" => {
                repo.append_message(&Message::text(
                    id,
                    Role::Assistant,
                    "another window",
                    opencode_core::now_millis(),
                ))
                .unwrap();
            }
            _ => {}
        }
        let rows = repo.load_messages(id).unwrap();
        recover_shortcut(&mut host).await;
        assert!(!matches!(&host.state.overlay, Overlay::Fork(_)), "{case}");
        assert!(host.state.composer.is_empty() && !host.state.has_files());
        assert_eq!(host.session_id, id);
        assert_eq!(repo.load_messages(id).unwrap(), rows);
        assert_eq!(mock.turn_requests().len(), 1);
        host.runtime.shutdown().await;
        mock.shutdown();
    }
}

#[tokio::test]
async fn interrupted_media_requires_each_review_page_and_a_physical_confirmation_after_resize() {
    for mini in [None, Some(20)] {
        let text = format!("{}last original line", "review this detail\n".repeat(26));
        let (mock, _f, mut host, saved) = interrupt_with_files(mini, &text, "long").await;
        let id = host.session_id;
        recover_shortcut(&mut host).await;
        assert!(!display(&mut host, 34, 7).contains("Ctrl+Y fork"));
        let first = display(&mut host, 74, 18);
        assert!(first.contains("diagram.png") && first.contains("review.pdf"));
        assert!(!first.contains("Ctrl+Y fork"));
        physical_key(&mut host, KeyCode::End, KeyModifiers::NONE).await;
        let last = display(&mut host, 74, 18);
        assert!(last.contains("Skipped rows") && last.contains("last original line"));
        recovery_key(&mut host, 'y').await;
        assert_eq!(host.session_id, id);
        for pass in 0..2 {
            physical_key(&mut host, KeyCode::Home, KeyModifiers::NONE).await;
            let mut complete = false;
            for _ in 0..12 {
                let frame = display(&mut host, 74, 18);
                if frame.contains("Ctrl+Y fork") {
                    complete = true;
                    break;
                }
                physical_key(&mut host, KeyCode::PageDown, KeyModifiers::NONE).await;
            }
            assert!(complete);
            let repeat = KeyEvent::new_with_kind(
                KeyCode::Char('y'),
                KeyModifiers::CONTROL,
                KeyEventKind::Repeat,
            );
            host.handle_terminal_event(Event::Key(repeat)).await;
            assert_eq!(host.session_id, id);
            assert!(host.state.composer.is_empty() && !host.state.has_files());
            if pass == 0 {
                host.handle_terminal_event(Event::Resize(74, 18)).await;
                recovery_key(&mut host, 'y').await;
                assert_eq!(host.session_id, id);
                assert!(!display(&mut host, 74, 18).contains("Ctrl+Y fork"));
            } else {
                recovery_key(&mut host, 'y').await;
            }
        }
        assert_ne!(host.session_id, id);
        assert!(host.state.overlay.is_none() && host.state.has_files());
        assert_eq!(host.state.composer.text(), text);
        assert_eq!(host.runtime.repository.load_messages(id).unwrap(), saved);
        assert_eq!(mock.turn_requests().len(), 1);
        host.runtime.shutdown().await;
        mock.shutdown();
    }
}

#[tokio::test]
async fn interrupted_media_confirm_rechecks_live_owner_files_approval_and_edited_draft() {
    for (i, case) in [
        "cancel",
        "forged",
        "paste",
        "labels",
        "grant",
        "credentials",
        "edited",
        "changed model",
        "policy",
        "checkout",
        "replaced",
        "staged and removed",
        "hidden",
        "queue",
        "actor",
        "new session",
    ]
    .into_iter()
    .enumerate()
    {
        let (mock, f, mut host, saved) =
            interrupt_with_files((i % 2 == 0).then_some(20), MEDIA_PROMPT, "unchanged").await;
        let source = host.session_id;
        let repo = host.runtime.repository.clone();
        recover_shortcut(&mut host).await;
        assert!(display(&mut host, 112, 28).contains("Ctrl+Y fork"));
        match case {
            "cancel" => physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await,
            "forged" => {
                let action = crate::tui::fork_picker::Action::Confirm(Uuid::new_v4());
                let Overlay::Fork(menu) = &mut host.state.overlay else {
                    panic!("missing fork")
                };
                menu.armed = Some(action);
                host.execute_effect(Effect::ForkPicker {
                    session: source,
                    action,
                })
                .await;
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("no dispatch".into()))
                    .await;
            }
            "labels" => {
                let Overlay::Fork(menu) = &mut host.state.overlay else {
                    panic!("missing fork")
                };
                menu.preview.as_mut().unwrap().files.swap(0, 1);
            }
            "grant" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: source,
                action: PermissionAction::Read,
                target: "note.txt".to_owned(),
                description: None,
            }),
            "credentials" => f
                .paths
                .auth_store()
                .save_api_key("anthropic", "review.pdf")
                .unwrap(),
            "edited" => host.state.composer.set_text("keep this draft"),
            "changed model" => host.state.catalog_models.clear(),
            "policy" => f.write_global_config("[permissions]\nread=\"deny\"\n"),
            "checkout" => host.checkout_owner = Arc::new(()),
            "replaced" => {
                let mut replacement = saved[0].clone();
                if let MessagePart::Image { data, .. } = &mut replacement.parts[1] {
                    *data = opencode_core::encode_base64(b"\x89PNG\r\n\x1a\nother contents");
                }
                repo.save_message(&replacement).unwrap();
                repo.save_message(&saved[0]).unwrap();
            }
            "staged and removed" => {
                host.state.pending_files =
                    crate::cli::attachments::PendingFiles::from_stored_media(
                        saved[0].parts[1..].to_vec(),
                    )
                    .unwrap();
                assert!(host.state.pending_files.remove(0));
                assert!(host.state.pending_files.remove(0));
            }
            "hidden" => host.state.mini_replay = Some(1),
            "queue" => host.state.followups.pause(),
            "actor" => host.active_agent = Some("other".into()),
            "new session" => host.state.session_id = Some(Uuid::new_v4()),
            _ => unreachable!(),
        }
        let draft = host.state.composer.text();
        recovery_key(&mut host, 'y').await;
        assert_eq!(host.session_id, source, "{case}");
        assert_eq!(host.session_rows().unwrap().0.len(), 1, "{case}");
        assert_eq!(host.state.composer.text(), draft, "{case}");
        assert_eq!(repo.load_messages(source).unwrap(), saved, "{case}");
        assert!(
            !host.state.has_files() && host.active_job.is_none(),
            "{case}"
        );
        assert_eq!(mock.turn_requests().len(), 1);
        host.runtime.shutdown().await;
        mock.shutdown();
    }
}

#[tokio::test]
async fn interrupted_files_only_require_a_whole_painted_tray_or_inline_labels_and_never_invent_text(
) {
    for (mini, case) in [
        (None, "tray"),
        (Some(20), "tray"),
        (None, "inline"),
        (Some(20), "inline"),
    ] {
        let (mock, _f, mut host, saved) = interrupt_with_files(mini, "", case).await;
        let source = host.session_id;
        let repo = host.runtime.repository.clone();
        assert!(matches!(
            saved[0].parts.as_slice(),
            [MessagePart::Image { .. }, MessagePart::Document { .. }]
        ));
        assert!(
            display(&mut host, 108, 28).contains("Ctrl+X S"),
            "{case} {mini:?}"
        );
        recover_shortcut(&mut host).await;
        recovery_key(&mut host, 'y').await;
        assert_eq!(host.session_id, source);
        let page = display(&mut host, 108, 28);
        for shown in [
            "Attachments only",
            "Image · diagram.png",
            "PDF · review.pdf",
            "Ctrl+Y fork",
        ] {
            assert!(page.contains(shown), "{shown}");
        }
        for hidden in [
            "R reuse",
            "Ctrl+U",
            "iVBOR",
            "JVBER",
            "saved PDF contents",
            "saved image contents",
        ] {
            assert!(!page.contains(hidden));
        }
        recovery_key(&mut host, 'y').await;
        let fork = host.session_id;
        assert_ne!(fork, source);
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(host.state.composer.is_empty() && host.active_job.is_none());
        assert_eq!(
            host.state.file_labels().collect::<Vec<_>>(),
            [("image", "diagram.png"), ("PDF", "review.pdf")]
        );
        assert!(repo.load_messages(fork).unwrap().is_empty());
        assert_eq!(repo.load_messages(source).unwrap(), saved);
        assert_eq!(mock.turn_requests().len(), 1);
        let restored = display(&mut host, 108, 28);
        assert!(restored.contains("diagram.png") && restored.contains("review.pdf"));
        // Only a new, deliberate Enter on the restored draft can send.
        if case == "tray" {
            physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            assert!(host.state.busy);
            assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
            assert_eq!(repo.load_messages(fork).unwrap()[0].parts, saved[0].parts);
            assert_eq!(repo.load_messages(source).unwrap(), saved);
            assert_eq!(mock.turn_requests().len(), 2);
        }
        host.runtime.shutdown().await;
        mock.shutdown();
    }
}

#[tokio::test]
async fn interrupted_files_only_reject_missing_stale_private_and_changed_receipts() {
    for (i, case) in [
        "unpainted",
        "clipped",
        "stale checkout",
        "stale batch",
        "stale editor",
        "resize before enter",
        "pre checkout",
        "post checkout",
        "provisional tool",
        "reasoning",
        "missing chip",
        "changed selection",
        "private",
        "unexpected body",
        "changed policy",
        "replaced input",
    ]
    .into_iter()
    .enumerate()
    {
        let (mock, f, mut host, saved) =
            interrupt_with_files((i % 2 == 0).then_some(20), "", case).await;
        let source = host.session_id;
        let repo = host.runtime.repository.clone();
        let review = matches!(
            case,
            "changed policy" | "changed selection" | "replaced input"
        );
        if review {
            recover_shortcut(&mut host).await;
            assert!(display(&mut host, 116, 28).contains("Ctrl+Y fork"));
        }
        match case {
            "missing chip" => {
                let chip=host.state.transcript.iter_mut().find(|entry|matches!(entry,TranscriptEntry::User{text} if text.contains("diagram.png"))).unwrap();
                *chip = TranscriptEntry::User {
                    text: "[image: unrelated.png]".into(),
                };
            }
            "changed selection" => host.checkout_owner = Arc::new(()),
            "private" => f
                .paths
                .auth_store()
                .save_api_key("anthropic", "diagram.png")
                .unwrap(),
            "unexpected body" => {
                let mut changed = saved[0].clone();
                changed.parts.insert(0, MessagePart::text("unexpected"));
                repo.save_message(&changed).unwrap();
            }
            "changed policy" => f.write_global_config("[permissions]\nread=\"deny\"\n"),
            "replaced input" => {
                let mut changed = saved[0].clone();
                changed.parts.swap(0, 1);
                repo.save_message(&changed).unwrap();
            }
            _ => assert!(host.interrupted_prompt.is_none(), "{case}"),
        }
        let rows = repo.load_messages(source).unwrap();
        if review {
            recovery_key(&mut host, 'y').await;
        } else {
            recover_shortcut(&mut host).await;
            assert!(!matches!(host.state.overlay, Overlay::Fork(_)), "{case}");
        }
        assert!(host.state.composer.is_empty() && !host.state.has_files());
        assert_eq!(host.session_id, source, "{case}");
        assert_eq!(host.session_rows().unwrap().0.len(), 1);
        assert_eq!(repo.load_messages(source).unwrap(), rows);
        assert_eq!(mock.turn_requests().len(), 1);
        host.runtime.shutdown().await;
        mock.shutdown();
    }
}

#[tokio::test]
async fn interrupted_prompt_after_save_needs_a_fresh_review_and_forks_before_the_original() {
    for mini in [None, Some(20)] {
        let (arrived, started) = tokio::sync::oneshot::channel();
        let (unblock, hold) = tokio::sync::oneshot::channel();
        let provider = MockAnthropic::start_with_gate(Vec::new(), Some((arrived, hold))).await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut options = fixture.options();
        options.mini_replay = mini;
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let mut host = Host::new(runtime, options).unwrap();
        let source = host.session_id;
        host.rename_session(source, "Recovery".into());
        let prompt = "interrupt this Ω request";
        host_type(&mut host, prompt).await;
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        tokio::time::timeout(Duration::from_secs(12), started)
            .await
            .unwrap()
            .unwrap();
        let stored = host.runtime.repository.load_messages(source).unwrap();
        assert_eq!(stored.len(), 1);
        host.handle_agent_event(AgentEvent::ReasoningDelta {
            session_id: source,
            message_id: Uuid::new_v4(),
            delta: "still thinking".into(),
        });
        if mini.is_none() {
            physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
        } else {
            physical_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
        }
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
        let _ = unblock.send(());
        let stopped = display(&mut host, 100, 30);
        assert!(stopped.contains("Ctrl+X S"), "{stopped}");
        assert!(host.state.composer.is_empty() && host.state.prompt_rows.is_empty());
        assert_eq!(
            host.runtime.repository.load_messages(source).unwrap(),
            stored
        );
        recover_shortcut(&mut host).await;
        let Overlay::Fork(menu) = &host.state.overlay else {
            panic!("missing interrupted fork")
        };
        assert_eq!(menu.rows.len(), 1);
        assert_eq!(menu.preview.as_ref().unwrap().before, Some(stored[0].id));
        physical_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
        assert_eq!(host.session_id, source);
        assert!(display(&mut host, 110, 26).contains("Ctrl+Y fork"));
        physical_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
        assert_ne!(host.session_id, source);
        assert_eq!(host.state.composer.text(), prompt);
        assert_eq!(
            host.runtime.repository.load_messages(source).unwrap(),
            stored
        );
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(host.active_job.is_none());
        assert!(display(&mut host, 110, 26).contains("Restored prompt"));
        repeat(&mut host, KeyCode::Enter);
        assert_eq!(provider.turn_requests().len(), 1);
        host_type(&mut host, " revised").await;
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        let saved = host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap();
        assert_eq!(saved.iter().filter(|row| row.role == Role::User).count(), 1);
        assert_eq!(
            host.runtime.repository.load_messages(source).unwrap(),
            stored
        );
        assert_eq!(provider.turn_requests().len(), 2);
        provider.shutdown();
    }
}

#[tokio::test]
async fn interrupted_prompt_before_save_restores_without_allocating_a_session_or_auto_sending() {
    // On the single-threaded test runtime neither key yields to the
    // runner task. Its first poll therefore observes cancellation.
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let text = "before persistence";
    host_type(&mut host, text).await;
    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
    assert!(host
        .runtime
        .repository
        .load_messages(source)
        .unwrap()
        .is_empty());
    assert!(host.state.composer.is_empty());
    assert!(display(&mut host, 100, 25).contains("recover the unsent prompt"));
    host.execute_effect(Effect::ReviewInterruption(source))
        .await;
    assert!(host.state.composer.is_empty());
    recover_shortcut(&mut host).await;
    assert_eq!(host.state.composer.text(), text);
    assert_eq!(host.session_id, source);
    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    assert!(display(&mut host, 90, 25).contains("Restored prompt"));
    repeat(&mut host, KeyCode::Enter);
    assert!(host.active_job.is_none() && provider.turn_requests().is_empty());
    assert_eq!(host.session_rows().unwrap().0.len(), 1);
    assert!(host
        .runtime
        .repository
        .load_messages(source)
        .unwrap()
        .is_empty());
    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert_eq!(provider.turn_requests().len(), 1);
    let saved = host.runtime.repository.load_messages(source).unwrap();
    assert_eq!(saved.iter().filter(|row| row.role == Role::User).count(), 1);
    assert_eq!(
        host.state
            .transcript
            .iter()
            .filter(
                |row| matches!(row, TranscriptEntry::User { text: submitted } if submitted == text)
            )
            .count(),
        1
    );
    provider.shutdown();
}

#[tokio::test]
async fn interrupted_prompt_never_reopens_private_busy_steered_or_obsolete_work() {
    for case in [
        "text",
        "tool",
        "arguments",
        "next draft",
        "deleted draft",
        "queue",
        "steer",
        "initial",
        "folded",
        "lag",
        "external stop",
        "stale epoch",
        "changed history",
        "changed credentials",
        "lost owner",
        "editing after stop",
        "replaced prompt",
        "marked paste",
        "editing during review",
        "new credentials during review",
        "new message during review",
        "dismiss review",
    ] {
        let (arrived, started) = tokio::sync::oneshot::channel();
        let (unblock, hold) = tokio::sync::oneshot::channel();
        let provider = MockAnthropic::start_with_gate(Vec::new(), Some((arrived, hold))).await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let session = host.session_id;
        host.rename_session(session, "Review".into());
        let text = "sensitive prompt";
        // No receipt on first launch, and this chord must never type "s".
        recover_shortcut(&mut host).await;
        assert!(host.state.composer.is_empty() && host.active_job.is_none());
        match case {
            "initial" => host.submit_initial(text).await,
            _ => {
                match case {
                    "folded" => {
                        host.state.view.fold_prompts = true;
                        host.state.composer.set_text(&"x".repeat(1030));
                    }
                    "marked paste" => {
                        host.handle_terminal_event(Event::Paste("inserted material ".repeat(128)))
                            .await;
                    }
                    _ => host_type(&mut host, text).await,
                }
                physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            }
        }
        tokio::time::timeout(Duration::from_secs(10), started)
            .await
            .unwrap()
            .unwrap();
        let message_id = Uuid::new_v4();
        match case {
            "text" => host.handle_agent_event(AgentEvent::TextDelta {
                session_id: session,
                message_id,
                delta: "reply".into(),
            }),
            "tool" => host.handle_agent_event(AgentEvent::ToolCallStarted {
                session_id: session,
                message_id,
                call_id: "read".into(),
                name: "read".into(),
                arguments: serde_json::json!({"path":"main.rs"}),
            }),
            "arguments" => host.handle_agent_event(AgentEvent::ToolInputProgress {
                session_id: session,
                message_id,
                pending_calls: 1,
                argument_bytes: 4,
            }),
            "next draft" => host_type(&mut host, "keep me").await,
            "deleted draft" => {
                host_type(&mut host, "x").await;
                host_key_plain(&mut host, KeyCode::Backspace).await;
            }
            "queue" => queue_text(&mut host, "keep waiting").await,
            "steer" => {
                host_type(&mut host, "steer me").await;
                recover_shortcut(&mut host).await;
                assert_eq!(host.state.composer.text(), "steer me");
                assert!(waiting(&host).is_empty());
                physical_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
            }
            "lag" => host.missed_events(1),
            _ => {}
        }
        if case == "external stop" {
            host.runner.cancel();
        } else {
            physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
        }
        assert_eq!(
            next_turn(&mut host).await.reason,
            TurnStopReason::Cancelled,
            "{case}"
        );
        let _ = unblock.send(());
        let reviewing = case.ends_with("review");
        if reviewing {
            recover_shortcut(&mut host).await;
            assert!(display(&mut host, 110, 26).contains("Ctrl+Y fork"));
        }
        match case {
            "stale epoch" => host.state.transcript_epoch += 1,
            "changed history" | "new message during review" => {
                host.runtime
                    .repository
                    .append_message(&Message::text(
                        session,
                        Role::User,
                        "another window",
                        opencode_core::now_millis(),
                    ))
                    .unwrap();
            }
            "changed credentials" | "new credentials during review" => {
                fixture
                    .paths
                    .auth_store()
                    .save_api_key("anthropic", text)
                    .unwrap();
            }
            "lost owner" => host.state.worker_parent = Some(Uuid::new_v4()),
            "editing after stop" => host_type(&mut host, "keep me").await,
            "editing during review" => host.state.composer.set_text("keep this new draft"),
            "dismiss review" => physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await,
            "replaced prompt" => {
                let row = host
                    .state
                    .transcript
                    .iter_mut()
                    .find(|entry| matches!(entry, TranscriptEntry::User { .. }))
                    .unwrap();
                *row = TranscriptEntry::User {
                    text: "different text".into(),
                };
            }
            _ => {}
        }
        let before = host.runtime.repository.load_messages(session).unwrap();
        let draft = host.state.composer.text();
        if reviewing && case != "dismiss review" {
            physical_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
            assert!(
                matches!(&host.state.overlay, Overlay::Fork(menu) if menu.warning.is_some()),
                "{case}"
            );
        } else {
            recover_shortcut(&mut host).await;
            assert!(!matches!(host.state.overlay, Overlay::Fork(_)), "{case}");
        }
        assert_eq!(host.state.composer.text(), draft, "{case}");
        assert_eq!(host.session_id, session);
        assert_eq!(host.session_rows().unwrap().0.len(), 1);
        assert_eq!(
            host.runtime.repository.load_messages(session).unwrap(),
            before
        );
        assert_eq!(provider.turn_requests().len(), 1);
        if case == "queue" {
            assert_eq!(waiting(&host), ["keep waiting"]);
        }
        provider.shutdown();
    }
}

#[tokio::test]
async fn queue_keeps_folded_rows_distinct_through_moves_removal_and_stale_requests() {
    let body = "  東京\nHIDDEN_MIDDLE\nlast   ";
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(100);
        prepare_queue_job(&mut host);
        let session = host.session_id;
        queue_text(&mut host, body).await;
        host.state.composer.insert_paste(body);
        ctrl_key(&mut host, 'q').await;
        queue_text(&mut host, "remove me").await;
        let restore = |host: &mut Host| {
            host.state
                .handle_key(
                    KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL),
                    Instant::now(),
                )
                .pop()
                .unwrap()
        };
        let stale = restore(&mut host);
        assert_eq!(host.state.followups.move_prompt(session, 1, true), Some(0));
        host.execute_effect(stale).await;
        let stale = restore(&mut host);
        assert_eq!(
            host.state.followups.remove(session, 2).as_deref(),
            Some("remove me")
        );
        host.execute_effect(stale).await;
        let stale = restore(&mut host);
        host.state.session_id = Some(Uuid::new_v4());
        host.execute_effect(stale).await;
        host.state.session_id = Some(session);
        assert!(host.state.composer.is_empty());
        assert_eq!(waiting(&host), [body, body]);
        assert!(!host.state.followups.mergeable(session, 0));
        assert!(host.state.followups.mergeable(session, 1));
        ctrl_key(&mut host, 'k').await;
        assert!(host.state.picker_barrier);
        ctrl_key(&mut host, 'q').await;
        assert_eq!(waiting(&host), [body]);
        assert!(display(&mut host, 110, 28).contains("[Pasted 3 lines]"));
        assert!(!host.state.can_edit_externally(false));
        assert_eq!(host.state.composer.take_prompt().as_deref(), Some(body));
        ctrl_key(&mut host, 'k').await;
        assert_eq!(host.state.composer.text(), body);
        assert!(host.state.composer.plain_queue_input());
        assert!(host.state.queued().is_none());
    }
}

#[tokio::test]
async fn launched_draft_undo_cannot_authorize_queue_append_or_interactive_recall() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(12);
        prepare_queue_job(&mut host);
        let body = "startup text λ";
        host.state.composer.set_external_prompt(body);
        for after_restore in [false, true] {
            let draft = &mut host.state.composer;
            if after_restore {
                draft.select_drag(0..body.chars().count(), true);
                draft.insert_str("different local replacement");
                assert!(draft.plain_queue_input() && draft.can_clear_prompt());
                draft.undo_edit(false);
                assert!(!draft.can_clear_prompt());
                draft.undo_edit(true);
                assert!(draft.can_clear_prompt());
            } else {
                draft.insert_char('x');
            }
            draft.undo_edit(false);
            draft.deselect();
            assert_eq!(draft.text(), body);
            assert!(!draft.can_clear_prompt() && !draft.plain_queue_input());
            display(&mut host, 110, 28);
            ctrl_key(&mut host, 'q').await;
            assert_eq!(waiting(&host), [body]);
            assert!(!host.state.followups.mergeable(host.session_id, 0));
            ctrl_key(&mut host, 'k').await;
            display(&mut host, 110, 28);
            assert_eq!(host.state.composer.text(), body);
            assert!(!host.state.composer.can_clear_prompt());
        }
        let draft = &mut host.state.composer;
        draft.record_queued(body.to_owned(), draft.queue_origin(body));
        assert!(!draft.has_prompt_history());
        draft.replace_token(0, body.chars().count(), "new local question");
        assert!(draft.plain_queue_input());
        assert_eq!(draft.take_prompt().as_deref(), Some("new local question"));
        assert!(draft.has_prompt_history());
    }
}

#[tokio::test]
async fn queue_preserves_in_memory_boundaries_warning_and_atomic_file_tokens() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(100);
        prepare_queue_job(&mut host);
        for case in [
            "reference",
            "edited",
            "clipboard",
            "external",
            "uncertain",
            "file",
            "short",
        ] {
            let draft = &mut host.state.composer;
            draft.clear();
            match case {
                "external" => draft.set_external_prompt("launch prompt"),
                "clipboard" => {
                    draft.set_text("/status");
                    draft.mark_clipboard_command();
                    draft.replace_token(0, 0, "explain ");
                }
                "uncertain" => {
                    draft.set_text("waiting for receipt");
                    let held = draft.take_accepted_steer(draft.text());
                    draft.restore_steer(held, true);
                }
                "file" => {
                    draft.set_text("docs/東京 sample.rs ");
                    draft.note_file(0, "docs/東京 sample.rs", false);
                }
                "short" => draft.insert_paste("small paste"),
                _ => {
                    draft.set_text("inspect ");
                    draft.append_reference("src/main.rs\nMEMORY_ONLY\n\n", 8, "src/main.rs");
                    if case == "edited" {
                        draft.replace_token(11, 12, "X");
                    }
                }
            }
            let body = draft.text();
            let cursor = draft.cursor();
            let revision = draft.projection_revision();
            display(&mut host, 110, 28);
            ctrl_key(&mut host, 'q').await;
            assert_eq!(waiting(&host), [body.as_str()], "{case}");
            ctrl_key(&mut host, 'k').await;
            let draft = &host.state.composer;
            assert_eq!(draft.text(), body);
            assert_eq!(draft.cursor(), cursor);
            assert!(!revision.ptr_eq(&draft.projection_revision()));
            assert!(!draft.plain_queue_input());
            if case == "uncertain" {
                assert!(draft
                    .restored_steer
                    .is_some_and(|r| r.uncertain && !r.painted));
            }
            display(&mut host, 110, 28);
            if case == "file" {
                host.state.composer.backspace();
                host.state.composer.backspace();
                assert!(host.state.composer.is_empty());
            } else if case != "short" {
                assert!(!host.state.composer.can_clear_prompt(), "{case}");
                if case == "clipboard" {
                    host.state.composer.replace_token(0, 8, "");
                    assert!(host.state.composer.clipboard_command());
                }
                if matches!(case, "clipboard" | "reference" | "edited") {
                    assert!(!host.state.can_edit_externally(false));
                    let before = host.state.stash_len();
                    host.state.stash_draft();
                    assert_eq!(host.state.stash_len(), before + 1);
                    assert!(host.state.memory_candidate(0).is_none());
                }
            }
        }
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn queued_history_and_withdrawn_pastes_retain_only_their_own_origins() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let body = "  lead\nhidden\ntail   ";
    let draft = &mut host.state.composer;
    draft.insert_paste(body);
    let origin = draft.queue_origin(body);
    let stale = draft.queue_origin("something else");
    let held = draft.take_accepted_steer(body.to_owned());
    assert!(held.portable());
    host.state.followups.park_withdrawn(session, held);
    ctrl_key(&mut host, 'k').await;
    assert!(display(&mut host, 110, 28).contains("[Pasted 3 lines]"));
    let draft = &mut host.state.composer;
    assert_eq!(draft.text(), body);
    draft.set_text("do not replace");
    draft.restore_queued("  lead\nedited\ntail   ", origin.clone());
    draft.restore_queued("something else", stale);
    assert_eq!(draft.text(), "do not replace");
    draft.clear();
    draft.record_queued("unverified".into(), origin);
    assert!(!draft.has_prompt_history());
    draft.set_external_prompt("external");
    draft.record_queued("external".into(), draft.queue_origin("external"));
    assert!(!draft.has_prompt_history());
    draft.clear();
    prepare_queue_job(&mut host);
    host.state.composer.insert_paste(body);
    ctrl_key(&mut host, 'q').await;
    host.state.busy = false;
    host.state.turn_finished_seen = true;
    let submission = host
        .state
        .finish_followups(session, host.job_seq, true)
        .unwrap();
    assert_eq!(submission.text, body);
    assert!(host.state.composer.history_prev());
    assert_eq!(
        host.state
            .projected_draft()
            .chars
            .iter()
            .collect::<String>(),
        "[Pasted 3 lines]"
    );
    assert_eq!(host.state.composer.take_prompt().as_deref(), Some(body));
}

#[tokio::test]
async fn queued_file_skill_collisions_follow_the_row_through_reorder_dispatch_and_recall() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_workspace_file(
        ".opencode/skills/pair-alpha/SKILL.md",
        "---\ndescription: private\ndisable-model-invocation: true\n---\nPRIVATE_SKILL",
    );
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    host.rename_session(session, "queue fixture".into());
    submit_draft(&mut host, "start").await;
    let text = "  Ω @pair-alpha ";
    queue_text(&mut host, text).await;
    host.state.composer.set_text("  Ω @pair");
    host.state
        .insert_workspace_file("pair", 0, 4, "@pair-alpha");
    host_key_plain(&mut host, KeyCode::F(8)).await;
    assert_eq!(waiting(&host), [text, text]);
    assert_eq!(host.state.followups.move_prompt(session, 1, true), Some(0));
    assert!(!host.state.followups.mergeable(session, 0));
    assert!(host.state.followups.mergeable(session, 1));
    host.state.composer.set_text("unsent @pair-alpha");
    for _ in 0..3 {
        next_turn(&mut host).await;
        assert_eq!(host.state.composer.text(), "unsent @pair-alpha");
    }
    let requests = endpoint.turn_requests();
    assert_eq!(requests.len(), 3);
    let hint = "The current user message mentions pair-alpha.";
    assert!(!requests[1].contains(hint) && requests[1].contains(text));
    assert!(requests[2].contains(hint) && requests[2].contains(text));
    assert!(requests.iter().all(|body| !body.contains("PRIVATE_SKILL")));

    // The last of the two identical entries was typed. Recall must not
    // inherit a stale mark from the previous automatic dispatch.
    assert!(host.state.composer.history_prev());
    assert_eq!(host.state.composer.text(), text);
    assert!(host
        .state
        .composer
        .take_submission()
        .unwrap()
        .occupied
        .is_empty());

    // Restore the marked row, then requeue it. The cue survives both paths.
    submit_draft(&mut host, "again").await;
    host.state.composer.set_text("  Ω @pair");
    host.state
        .insert_workspace_file("pair", 0, 4, "@pair-alpha");
    ctrl_key(&mut host, 'q').await;
    ctrl_key(&mut host, 'k').await;
    assert_eq!(host.state.composer.text(), text);
    assert!(host.state.context_hint().unwrap().contains("@pair-alpha"));
    ctrl_key(&mut host, 'q').await;
    assert!(host.state.queued().is_none());
    assert_eq!(host.state.composer.text(), text);
    assert!(host.state.context_hint().unwrap().contains("@pair-alpha"));
    assert!(display(&mut host, 110, 28).contains("@pair-alpha"));
    ctrl_key(&mut host, 'q').await;
    next_turn(&mut host).await;
    next_turn(&mut host).await;
    assert!(host.state.composer.history_prev());
    let recalled = host.state.composer.take_submission().unwrap();
    assert_eq!(recalled.text, text.trim());
    assert_eq!(recalled.occupied.len(), 1);
    assert_eq!(&recalled.text[recalled.occupied[0].clone()], "@pair-alpha");
    assert!(!endpoint.turn_requests()[4].contains(hint));
    endpoint.shutdown();
}

#[tokio::test]
async fn review_pauses_drain_reorders_and_restores_without_replacing_edits() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "Named".into());
    submit_draft(&mut host, "initial request").await;
    for text in ["first waiting", "second waiting", "third waiting"] {
        queue_text(&mut host, text).await;
    }
    host.state.composer.set_text("keep private draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    workspace_shortcut(&mut host, 'q').await;
    let screen = display(&mut host, 110, 30);
    for label in ["Queued prompts", "3 paused", "Shift+↑↓", "third waiting"] {
        assert!(screen.contains(label), "{screen}");
    }
    assert!(!host.state.followups.running(host.session_id));
    host_key_plain(&mut host, KeyCode::Down).await;
    host_key(&mut host, KeyCode::Up, KeyModifiers::SHIFT).await;
    assert_eq!(
        waiting(&host),
        ["second waiting", "first waiting", "third waiting"]
    );
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(rendered_screen(&host.state).contains("Empty the draft"));
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(host.state.composer.text(), "keep private draft");
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert!(!host.state.busy && host.active_job.is_none());
    assert!(matches!(host.state.overlay, Overlay::Queue(_)));
    host.start_auto_resume_turn();
    assert!(host.active_job.is_none());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "keep private draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    host.state.composer.clear();
    submit_draft(&mut host, "/queue third").await;
    assert!(matches!(&host.state.overlay, Overlay::Queue(menu) if menu.matches == [2]));
    host_key(&mut host, KeyCode::Up, KeyModifiers::SHIFT).await;
    assert!(rendered_screen(&host.state).contains("Clear the filter"));
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), "third waiting");
    repeat(&mut host, KeyCode::Enter);
    assert!(host.state.overlay.is_none() && host.active_job.is_none());
    assert_eq!(waiting(&host), ["second waiting", "first waiting"]);
    assert_eq!(host.state.composer.history(), ["initial request"]);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.active_job.is_none() && !host.state.busy);
    assert_eq!(host.state.composer.text(), "third waiting");
    assert_eq!(host.state.composer.history(), ["initial request"]);
    assert_eq!(endpoint.turn_requests().len(), 1);
    assert!(display(&mut host, 110, 28).contains("third waiting"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    next_turn(&mut host).await;
    assert!(host.active_job.is_none());
    assert_eq!(waiting(&host), ["second waiting", "first waiting"]);
    let requests = endpoint.turn_requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].contains("third waiting"));
    for text in [
        "second waiting",
        "first waiting",
        "keep private draft",
        "/queue",
    ] {
        assert!(!requests[1].contains(text));
    }
    endpoint.shutdown();
}

#[tokio::test]
async fn delete_requires_a_visible_second_press_and_never_targets_a_changed_row() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_queue_job(&mut host);
    queue_text(&mut host, "one").await;
    queue_text(&mut host, "two").await;
    queue_text(&mut host, "three").await;
    submit_draft(&mut host, "/queue").await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert_eq!(waiting(&host), ["one", "two", "three"]);
    for (width, height) in [(1, 1), (9, 7), (30, 18)] {
        display(&mut host, width, height);
        host_key_plain(&mut host, KeyCode::Delete).await;
        assert_eq!(waiting(&host), ["one", "two", "three"]);
    }
    assert!(display(&mut host, 88, 24).contains("Del again"));
    repeat(&mut host, KeyCode::Delete);
    let old = press_key(&mut host.state, KeyCode::Delete).pop().unwrap();
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    display(&mut host, 88, 24);
    host.execute_effect(old.clone()).await;
    assert_eq!(waiting(&host), ["one", "two", "three"]);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key_plain(&mut host, KeyCode::Down).await;
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    display(&mut host, 88, 24);
    host.execute_effect(old.clone()).await;
    assert_eq!(waiting(&host), ["one", "two", "three"]);
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    host.execute_effect(old).await;
    assert_eq!(waiting(&host), ["one", "three"]);
    repeat(&mut host, KeyCode::Delete);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "three");
    assert_eq!(waiting(&host), ["one"]);
    complete(&mut host).await;
    workspace_shortcut(&mut host, 'q').await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    display(&mut host, 88, 24);
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(host.state.overlay.is_none() && host.state.queued().is_none());
    assert_eq!(host.state.composer.text(), "three");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn review_wins_the_turn_completion_race_and_blocks_stale_sends() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_queue_job(&mut host);
    queue_text(&mut host, "waiting").await;
    host.state.apply_event(&AgentEvent::TurnFinished {
        session_id: host.session_id,
        steps: 1,
        reason: TurnStopReason::Completed,
    });
    assert!(!host.state.busy && host.active_job.is_some());
    workspace_shortcut(&mut host, 'q').await;
    assert!(matches!(host.state.overlay, Overlay::Queue(_)));
    complete(&mut host).await;
    host.execute_effect(Effect::SendPrompt("stale send".into()))
        .await;
    host.execute_effect(Effect::ConfirmFast(Uuid::new_v4()))
        .await;
    assert!(host.active_job.is_none());
    assert_eq!(waiting(&host), ["waiting"]);
    assert!(host.state.composer.history().is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn automatic_drain_stops_on_mode_change_or_external_session_edits() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for case in ["upgrade", "model", "agent", "mode", "deleted"] {
        let mut host = test_host(&fixture).await;
        if case == "upgrade" {
            host_key_plain(&mut host, KeyCode::Tab).await;
            assert_eq!(host.state.mode, AgentMode::Plan);
        }
        prepare_queue_job(&mut host);
        queue_text(&mut host, "only as originally queued").await;
        let repo = host.runtime.repository.clone();
        let id = host.session_id;
        match case {
            "upgrade" => {
                host_key_plain(&mut host, KeyCode::Tab).await;
                assert_eq!(host.state.mode, AgentMode::Build);
            }
            "model" => {
                repo.update_session_model(id, "test-cheap").unwrap();
            }
            "agent" => {
                repo.set_session_agent(id, Some("changed")).unwrap();
            }
            "mode" => {
                repo.update_session_mode(id, AgentMode::Plan).unwrap();
            }
            "deleted" => assert!(repo.delete_session(id).unwrap()),
            _ => unreachable!(),
        }
        complete(&mut host).await;
        assert!(host.active_job.is_none(), "{case}");
        assert!(!host.state.followups.running(id));
        assert_eq!(waiting(&host), ["only as originally queued"]);
        assert!(host.state.composer.history().is_empty());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn session_undo_reviews_the_latest_waiting_line_only_at_its_exact_revision() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.keymap = serde_json::from_str(r#"{"session.undo":"f5,<leader>u"}"#).unwrap();
    prepare_queue_job(&mut host);
    queue_text(&mut host, "first").await;
    queue_text(&mut host, "second").await;
    let mut stale = host
        .state
        .handle_key(KeyEvent::from(KeyCode::F(5)), Instant::now());
    assert!(matches!(stale.as_slice(), [Effect::Queue(_)]));
    queue_text(&mut host, "third").await;
    host.execute_effect(stale.remove(0)).await;
    assert!(host.state.overlay.is_none() && host.state.followups.running(host.session_id));

    host.state.composer.set_text("keep me");
    host.state.composer.move_left();
    workspace_shortcut(&mut host, 'u').await;
    assert!(
        matches!(&host.state.overlay,Overlay::Queue(menu) if menu.click_wait && menu.selection()==Some(2))
    );
    assert!(host.state.awaiting_queue_frame());
    assert!(display(&mut host, 32, 8).contains("Enlarge to review"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    ctrl_key(&mut host, 'u').await;
    host_key_plain(&mut host, KeyCode::Up).await;
    assert_eq!(waiting(&host), ["first", "second", "third"]);
    assert_eq!(host.state.composer.text(), "keep me");
    assert_eq!(host.state.composer.cursor(), 6);
    assert!(display(&mut host, 116, 27).contains("› 3  third"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.cursor(), 6);

    workspace_shortcut(&mut host, 'q').await;
    assert!(display(&mut host, 116, 27).contains("› 1  first"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.composer.clear();
    complete(&mut host).await;
    physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.composer.is_empty());
    assert!(display(&mut host, 116, 27).contains("› 3  third"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(waiting(&host), ["first", "second"]);
    assert_eq!(host.state.composer.text(), "third");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

fn queue_notice(host: &mut Host, message: &str) {
    let Some(TranscriptEntry::Notice { text, .. }) = host.state.transcript.last() else {
        panic!("missing queue notice")
    };
    assert_eq!(text, message);
    assert!(display(host, 128, 32).contains(message), "{message}");
}

#[tokio::test]
async fn queue_recovery_keys_review_the_paused_queue_without_replacing_an_occupied_draft() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for mini in [None, Some(12)] {
        for (profile, key) in [
            (r#"{}"#, "Ctrl+X Q"),
            (r#"{"leader":"f11"}"#, "F11 Q"),
            (r#"{"session.queued_prompts":"f5"}"#, "F5"),
            (
                r#"{"session.queued_prompts":"none"}"#,
                "Ctrl+P → Review queued prompts",
            ),
            (
                r#"{"keybinds":{"leader":false}}"#,
                "Ctrl+P → Review queued prompts",
            ),
            (
                r#"{"session.list":"<leader>q"}"#,
                "Ctrl+P → Review queued prompts",
            ),
        ] {
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini;
            host.state.keymap = serde_json::from_str(profile).unwrap();
            prepare_steer_job(&mut host);
            queue_text(&mut host, "kept in this queue").await;
            host.state.followups.pause();
            queue_text(&mut host, "local draft").await;
            queue_notice(&mut host, &format!("Queue paused. Review with {key}."));
            match key {
                "Ctrl+X Q" => workspace_shortcut(&mut host, 'q').await,
                "F11 Q" => {
                    physical_key(&mut host, KeyCode::F(11), KeyModifiers::NONE).await;
                    physical_key(&mut host, KeyCode::Char('q'), KeyModifiers::NONE).await;
                }
                "F5" => physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await,
                _ => {
                    ctrl_key(&mut host, 'p').await;
                    host_type(&mut host, "Review queued prompts").await;
                    assert!(display(&mut host, 120, 30).contains("Review queued prompts"));
                    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
                }
            }
            assert!(
                display(&mut host, 120, 30).contains("Queued prompts"),
                "{profile}"
            );
            assert_eq!(host.state.composer.text(), "local draft");
            assert_eq!(waiting(&host), ["kept in this queue"]);
            assert!(!host.state.followups.running(host.session_id));
            host.runtime.shutdown().await;
        }
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queue_recovery_keys_keep_mid_line_slash_filters_and_hide_missing_commands() {
    use crate::tui::completions::{BuiltinCommand, SlashCommandKind};
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for (profile, key) in [
        (r#"{"session.queued_prompts":"f5"}"#, "F5"),
        (
            r#"{"session.list":"<leader>q"}"#,
            "Ctrl+P → Review queued prompts",
        ),
    ] {
        let mut host = test_host(&fixture).await;
        host.state.keymap = serde_json::from_str(profile).unwrap();
        prepare_steer_job(&mut host);
        queue_text(&mut host, "current queue row").await;
        host_type(&mut host, "/queue search").await;
        host_key_plain(&mut host, KeyCode::Left).await;
        let cursor = host.state.composer.cursor();
        assert_eq!(cursor, 12);
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        queue_notice(
            &mut host,
            &format!("Move to the end of the draft or use {key}."),
        );
        assert_eq!(host.state.composer.text(), "/queue search");
        assert_eq!(host.state.composer.cursor(), cursor);
        host.state
            .commands
            .retain(|row| row.kind != SlashCommandKind::Builtin(BuiltinCommand::Queue));
        assert!(host.state.queue_review_hint(host.session_id).is_none());
        assert_eq!(waiting(&host), ["current queue row"]);
        assert!(host.state.followups.running(host.session_id));
        host.runtime.shutdown().await;
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queue_recovery_keys_keep_staged_files_and_never_assume_a_slash_command() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.keymap = serde_json::from_str(r#"{"keybinds":{"leader":false}}"#).unwrap();
    prepare_queue_job(&mut host);
    queue_text(&mut host, "waiting").await;
    let id = host.session_id;
    assert_eq!(host.state.queue_review_hint(id).as_deref(), Some("/queue"));
    assert!(host.state.queue_review_hint(Uuid::new_v4()).is_none());
    fixture.write_workspace_file("staged.pdf", "%PDF-1.7\nlocal\n%%EOF");
    host.state
        .pending_files
        .append(&fixture.workspace.join("staged.pdf"))
        .unwrap();
    let batch = host.state.pending_files.batch_id();
    assert_eq!(
        host.state.queue_review_hint(id).as_deref(),
        Some("Ctrl+P → Review queued prompts")
    );
    ctrl_key(&mut host, 'p').await;
    host_type(&mut host, "Review queued prompts").await;
    assert!(display(&mut host, 120, 30).contains("Review queued prompts"));
    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    assert!(display(&mut host, 120, 30).contains("Queued prompts"));
    assert!(host.state.queue_review_hint(id).is_none());
    assert!(host.state.has_files());
    assert_eq!(host.state.pending_files.batch_id(), batch);
    assert_eq!(waiting(&host), ["waiting"]);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queue_recovery_keys_recall_the_original_draft_without_queueing_history() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for (profile, key, code, mods) in [
        (r#"{}"#, "Down", KeyCode::Down, KeyModifiers::NONE),
        (
            r#"{"prompt.history.next":"f5"}"#,
            "F5",
            KeyCode::F(5),
            KeyModifiers::NONE,
        ),
        (
            r#"{"prompt.history.next":"none"}"#,
            "Ctrl+Down",
            KeyCode::Down,
            KeyModifiers::CONTROL,
        ),
    ] {
        let mut host = test_host(&fixture).await;
        host.state.keymap = serde_json::from_str(profile).unwrap();
        prepare_steer_job(&mut host);
        host.state.composer.record_prompt("already sent");
        host.state.composer.set_text("keep this draft");
        physical_key(&mut host, KeyCode::Up, KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), "already sent");
        display(&mut host, 120, 28);
        physical_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
        queue_notice(
            &mut host,
            &format!("Return to your draft with {key} first."),
        );
        physical_key(&mut host, code, mods).await;
        assert_eq!(host.state.composer.text(), "keep this draft");
        assert!(waiting(&host).is_empty());
        host.runtime.shutdown().await;
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn disabled_queued_prompt_shortcuts_leave_no_append_ticket_or_stale_confirm() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.keymap = serde_json::from_str(
        r#"{"keybinds":{"queued_prompt.undo":false,"queued_prompt.delete":[]}}"#,
    )
    .unwrap();
    prepare_queue_job(&mut host);
    queue_text(&mut host, "first").await;
    queue_text(&mut host, "second").await;
    host.state.composer.set_text("untouched");
    workspace_shortcut(&mut host, 'q').await;
    let screen = display(&mut host, 110, 24);
    assert!(!screen.contains("Ctrl+U") && !screen.contains("Ctrl+D") && !screen.contains("Append"));
    assert!(!host.state.queue_merge_available());
    ctrl_key(&mut host, 'u').await;
    assert_eq!(host.state.composer.text(), "untouched");
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(display(&mut host, 110, 24).contains("Del again"));
    ctrl_key(&mut host, 'd').await;
    assert!(matches!(&host.state.overlay,Overlay::Queue(menu) if !menu.deleting));
    assert_eq!(waiting(&host), ["first", "second"]);
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(display(&mut host, 110, 24).contains("Del again"));
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert_eq!(waiting(&host), ["second"]);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.composer.clear();
    workspace_shortcut(&mut host, 'q').await;
    let screen = display(&mut host, 110, 24);
    assert!(screen.contains("Enter restores a draft") && !screen.contains("Ctrl+U"));
    ctrl_key(&mut host, 'u').await;
    assert_eq!(waiting(&host), ["second"]);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "second");
    assert!(waiting(&host).is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queued_prompt_shortcuts_only_affect_the_painted_picker_and_keep_recovery_guards() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.keymap =
        serde_json::from_str(r#"{"queued_prompt.undo":"f5","queued_prompt_delete":"ctrl+e"}"#)
            .unwrap();
    prepare_steer_job(&mut host);
    for row in ["first", "second", "third"] {
        queue_text(&mut host, row).await;
    }
    host.state.composer.set_text("original");
    workspace_shortcut(&mut host, 'q').await;
    let screen = display(&mut host, 108, 25);
    assert!(screen.contains("F5 Append") && !screen.contains("Ctrl+U Append"));
    ctrl_key(&mut host, 'u').await;
    ctrl_key(&mut host, 'd').await;
    assert!(matches!(&host.state.overlay,Overlay::Queue(menu) if !menu.deleting));
    host_key_plain(&mut host, KeyCode::Down).await;
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(host.state.composer.text(), "original");
    assert!(display(&mut host, 108, 25).contains("F5 Append"));
    repeat(&mut host, KeyCode::F(5));
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(host.state.composer.text(), "original\n\nsecond");
    assert_eq!(waiting(&host), ["first", "third"]);
    display(&mut host, 108, 25);
    host.state.composer.clear();
    workspace_shortcut(&mut host, 'q').await;
    display(&mut host, 108, 25);
    ctrl_key(&mut host, 'e').await;
    ctrl_key(&mut host, 'e').await;
    assert_eq!(waiting(&host), ["first", "third"]);
    let small = display(&mut host, 24, 6);
    assert!(!small.contains("Del again"));
    ctrl_key(&mut host, 'e').await;
    assert_eq!(waiting(&host), ["first", "third"]);
    let review = display(&mut host, 108, 25);
    assert!(review.contains("Ctrl+E") && review.contains("remove") && !review.contains("Ctrl+D"));
    let held = KeyEvent::new_with_kind(
        KeyCode::Char('e'),
        KeyModifiers::CONTROL,
        KeyEventKind::Repeat,
    );
    assert!(host.state.handle_key(held, Instant::now()).is_empty());
    ctrl_key(&mut host, 'e').await;
    assert_eq!(waiting(&host), ["third"]);
    display(&mut host, 108, 25);
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(host.state.composer.text(), "third");
    ctrl_key(&mut host, 'q').await;
    assert!(waiting(&host).is_empty());
    assert_eq!(host.state.composer.text(), "third");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queue_summaries_hide_folded_pastes_in_ribbon_rows_paging_and_filter() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let block = format!("QH_FIRST\n{}QH_LAST", "QH_MIDDLE\n".repeat(25));
    let long = format!("QH_SINGLE{}", "界".repeat(150));
    let exact = format!("fox λ {block} trail {long}");
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        prepare_queue_job(&mut host);
        host.state.composer.set_text("fox λ ");
        host.state.composer.insert_paste(&block);
        host.state.composer.insert_str(" trail ");
        host.state.composer.insert_paste(&long);
        ctrl_key(&mut host, 'q').await;
        host.state.composer.insert_paste("QH_SECOND\nline\nline");
        ctrl_key(&mut host, 'q').await;
        assert_eq!(waiting(&host), [exact.as_str(), "QH_SECOND\nline\nline"]);
        let ribbon = display(&mut host, 116, 28);
        assert!(
            ribbon.contains("fox λ [Pasted 27 lines]") && !ribbon.contains("QH_"),
            "{ribbon}"
        );
        workspace_shortcut(&mut host, 'q').await;
        let wide = display(&mut host, 116, 28);
        assert!(
            wide.contains("fox λ [Pasted 27 lines] trail [Pasted 159 chars]")
                && wide.contains("[Pasted 3 lines]")
                && !wide.contains("QH_"),
            "{wide}"
        );
        let narrow = display(&mut host, 58, 18);
        assert!(
            narrow.contains("[Pasted 27 lines]") && !narrow.contains("QH_"),
            "{narrow}"
        );
        host_key_plain(&mut host, KeyCode::PageDown).await;
        assert!(matches!(&host.state.overlay,Overlay::Queue(menu) if menu.offset == 0));
        host.state.handle_paste("fox TRAIL chars");
        assert!(matches!(&host.state.overlay,Overlay::Queue(menu) if menu.matches == [0]));
        host.state.handle_paste(" qh_middle");
        assert!(matches!(&host.state.overlay,Overlay::Queue(menu) if menu.matches.is_empty()));
        let filtered = display(&mut host, 116, 28);
        assert!(
            filtered.contains("No matching prompts") && !filtered.contains("QH_"),
            "{filtered}"
        );
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(waiting(&host), [exact.as_str(), "QH_SECOND\nline\nline"]);
        assert!(host.state.composer.is_empty());
    }
}

#[tokio::test]
async fn queue_summaries_respect_expansion_and_restore_only_the_selected_row() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let block = "one\nQH_VISIBLE\nend";
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        prepare_queue_job(&mut host);
        host.state.composer.insert_paste(block);
        ctrl_key(&mut host, 'q').await;
        host.state.composer.insert_paste(block);
        host.state.toggle_pastes();
        ctrl_key(&mut host, 'q').await;
        queue_text(&mut host, block).await;
        workspace_shortcut(&mut host, 'q').await;
        display(&mut host, 116, 28);
        host.state.handle_paste("visible");
        assert!(matches!(&host.state.overlay,Overlay::Queue(menu) if menu.matches == [1, 2]));
        let expanded = display(&mut host, 116, 28);
        // Only the menu is filtered. The ribbon behind it still shows
        // the first waiting draft with its original fold.
        let panel = expanded
            .split_once("◆ Queued prompts")
            .unwrap()
            .1
            .split_once('└')
            .unwrap()
            .0;
        assert!(
            panel.contains("› 2  one QH_VISIBLE end")
                && panel.contains("Prompt 2")
                && !panel.contains("[Pasted"),
            "{expanded}"
        );
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(waiting(&host), [block, block]);
        assert_eq!(host.state.composer.text(), block);
        assert_eq!(
            host.state
                .projected_draft()
                .chars
                .iter()
                .collect::<String>(),
            block
        );
        assert!(display(&mut host, 116, 28).contains("QH_VISIBLE"));
        assert!(!host.state.composer.plain_queue_input());
        assert_eq!(host.state.composer.take_prompt().as_deref(), Some(block));
        assert!(!host.state.followups.mergeable(host.session_id, 0));
        assert!(host.state.followups.mergeable(host.session_id, 1));
        host.state.view.paste_summary = false;
        workspace_shortcut(&mut host, 'q').await;
        display(&mut host, 116, 28);
        host.state.handle_paste("visible");
        assert!(matches!(&host.state.overlay,Overlay::Queue(menu) if menu.matches == [0, 1]));
    }
}

#[tokio::test]
async fn queue_summaries_keep_full_literal_text_for_deliberate_steer_and_resume_reviews() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for mini in [false, true] {
        for (key, hint) in [('s', "Ctrl+Y Steer"), ('r', "Ctrl+Y Resume")] {
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini.then_some(20);
            prepare_steer_job(&mut host);
            let block = if key == 's' {
                let block = "hello\nQH_EXPLICIT\nend";
                host.state.composer.insert_paste(block);
                ctrl_key(&mut host, 'q').await;
                block
            } else {
                let block = "hello QH_EXPLICIT end";
                queue_text(&mut host, block).await;
                block
            };
            workspace_shortcut(&mut host, 'q').await;
            let masked = display(&mut host, 116, 28);
            if key == 's' {
                assert!(masked.contains("[Pasted 3 lines]") && !masked.contains("QH_EXPLICIT"));
                // A folded paste can be reviewed alone but never qualifies
                // for the ordinary text-only batch resume shortcut.
                assert!(!host.state.may_resume_queue());
                ctrl_key(&mut host, 'r').await;
                let rejected = display(&mut host, 116, 28);
                assert!(!rejected.contains("QH_EXPLICIT") && !rejected.contains("Ctrl+Y Resume"));
                assert!(host.state.displayed_queue_steer().is_none());
            } else {
                assert!(masked.contains(block) && host.state.may_resume_queue());
            }
            ctrl_key(&mut host, key).await;
            ctrl_key(&mut host, 'y').await;
            let review = display(&mut host, 116, 28);
            assert!(
                review.contains(hint)
                    && review.contains("QH_EXPLICIT")
                    && review.contains("model costs"),
                "{review}"
            );
            assert_eq!(host.state.displayed_queue_steer().unwrap().1, block);
            host_key_plain(&mut host, KeyCode::Esc).await;
            let again = display(&mut host, 116, 28);
            if key == 's' {
                assert!(
                    !again.contains("QH_EXPLICIT") && again.contains("[Pasted 3 lines]"),
                    "{again}"
                );
            } else {
                assert!(again.contains(block));
            }
            assert_eq!(waiting(&host), [block]);
            assert!(!host.state.followups.running(host.session_id));
            assert_eq!(host.runner.pending_steers(), 0);
        }
    }
}

#[tokio::test]
async fn queue_filter_uses_whole_graphemes_and_home_end_revoke_stale_row_choices() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(20);
        prepare_queue_job(&mut host);
        for prompt in ["Core first", "Different", "Core last"] {
            queue_text(&mut host, prompt).await;
        }
        workspace_shortcut(&mut host, 'q').await;
        let heading = display(&mut host, 110, 24);
        assert!(
            heading.contains("Queued prompts · 3 paused   ▌Search queued prompts"),
            "{heading}"
        );
        assert!(heading.contains("Home / End"));
        host.state.handle_paste("core👩‍💻e\u{301}");
        let screen = display(&mut host, 110, 24);
        assert!(screen.contains("No matching prompts"));
        host_key_plain(&mut host, KeyCode::Backspace).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Queue(menu) if menu.query=="core👩‍💻" && menu.matches.is_empty())
        );
        host_key_plain(&mut host, KeyCode::Backspace).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Queue(menu) if menu.query=="core" && menu.matches==[0,2])
        );
        let screen = display(&mut host, 110, 24);
        assert!(
            screen.contains("Queued prompts · 3 paused   › core▌") && screen.contains("2 matches"),
            "{screen}"
        );
        let restore = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
        host_key_plain(&mut host, KeyCode::End).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Queue(menu) if menu.selection()==Some(2) && menu.click_wait)
        );
        host.execute_effect(restore).await;
        for code in [KeyCode::Enter, KeyCode::Delete, KeyCode::Delete] {
            host_key_plain(&mut host, code).await;
        }
        assert_eq!(waiting(&host), ["Core first", "Different", "Core last"]);
        assert!(host.state.composer.is_empty());
        let narrow = display(&mut host, 25, 14);
        assert!(
            narrow.contains("Queued prompts") && narrow.contains("› core▌"),
            "{narrow}"
        );
        ctrl_key(&mut host, 'u').await;
        assert!(host.state.composer.is_empty());
        assert!(display(&mut host, 110, 24).contains("› 3  Core last"));
        host_key_plain(&mut host, KeyCode::Home).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        assert!(display(&mut host, 110, 24).contains("› 1  Core first"));
        host.state.handle_paste("\u{202e}private");
        let rejected = display(&mut host, 110, 24);
        assert!(rejected.contains("Backspace to restore") && !rejected.contains('\u{202e}'));
        host_key_plain(&mut host, KeyCode::Backspace).await;
        assert!(display(&mut host, 110, 24).contains("› core▌"));
        ctrl_key(&mut host, 'u').await;
        assert_eq!(host.state.composer.text(), "Core first");
        assert_eq!(waiting(&host), ["Different", "Core last"]);
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn queue_filter_rejects_a_long_slash_search_without_truncating_or_consuming_the_prompt() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_queue_job(&mut host);
    let word = "海".repeat(256);
    queue_text(&mut host, "other").await;
    queue_text(&mut host, &word).await;
    let long = format!("/queue {word}界");
    submit_draft(&mut host, &long).await;
    assert_eq!(host.state.composer.text(), long);
    assert!(!matches!(host.state.overlay, Overlay::Queue(_)));
    assert!(rendered_screen(&host.state).contains("256"));
    assert_eq!(waiting(&host), ["other", word.as_str()]);
    host_key_plain(&mut host, KeyCode::Backspace).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(
        matches!(&host.state.overlay, Overlay::Queue(menu) if menu.query == word && menu.matches == [1])
    );
    assert!(host.state.composer.is_empty());
    assert!(host.state.composer.history().is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queue_filter_rejects_row_actions_until_backspace_and_a_fresh_paint() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for typed in [true, false] {
        let mut host = test_host(&fixture).await;
        prepare_queue_job(&mut host);
        let query = "🌊".repeat(256);
        let second = format!("target {query}");
        queue_text(&mut host, "other").await;
        queue_text(&mut host, &second).await;
        workspace_shortcut(&mut host, 'q').await;
        host.state.handle_paste(&query);
        display(&mut host, 92, 20);
        assert!(matches!(&host.state.overlay,Overlay::Queue(menu) if menu.matches == [1]));
        let stale = press_key(&mut host.state, KeyCode::Enter);
        assert!(matches!(&stale[..], [Effect::Queue(_)]));
        if typed {
            host_key_plain(&mut host, KeyCode::Char('x')).await;
        } else {
            host.state.handle_paste("x");
        }
        for phase in 0..3 {
            if phase == 1 {
                let invalid = display(&mut host, 92, 20);
                assert!(invalid.contains("Backspace") && invalid.contains("256"));
                assert!(!invalid.contains("target") && !invalid.contains("Restore"));
                host.state.handle_paste("untrusted");
                host_key_plain(&mut host, KeyCode::Char('a')).await;
            } else if phase == 2 {
                host_key_plain(&mut host, KeyCode::Backspace).await;
                display(&mut host, 26, 6);
            }
            for (code, mods) in [
                (KeyCode::Enter, KeyModifiers::NONE),
                (KeyCode::Char('u'), KeyModifiers::CONTROL),
                (KeyCode::Char('s'), KeyModifiers::CONTROL),
                (KeyCode::Up, KeyModifiers::SHIFT),
                (KeyCode::Down, KeyModifiers::ALT),
                (KeyCode::Delete, KeyModifiers::NONE),
                (KeyCode::Char('d'), KeyModifiers::CONTROL),
            ] {
                assert!(
                    host.state
                        .handle_key(KeyEvent::new(code, mods), Instant::now())
                        .is_empty(),
                    "{phase} {code:?}"
                );
            }
            assert!(
                matches!(&host.state.overlay,Overlay::Queue(menu) if !menu.deleting && menu.review.is_none())
            );
            assert_eq!(waiting(&host), ["other", second.as_str()]);
            assert!(host.state.composer.is_empty());
        }
        assert!(display(&mut host, 92, 20).contains("target"));
        for effect in stale {
            host.execute_effect(effect).await;
        }
        assert_eq!(waiting(&host), ["other", second.as_str()]);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), second);
        assert_eq!(waiting(&host), ["other"]);
        assert!(host.state.composer.history().is_empty());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn filter_and_page_review_never_send_or_move_staged_files() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_queue_job(&mut host);
    let long = format!("private filter\n{}last line 🐚", "many lines\n".repeat(10));
    queue_text(&mut host, "other").await;
    queue_text(&mut host, &long).await;
    fixture.write_workspace_file("original.pdf", "%PDF-1.7\noriginal\n%%EOF");
    host.state
        .pending_files
        .append(&fixture.workspace.join("original.pdf"))
        .unwrap();
    submit_draft(&mut host, "/queue").await;
    host.state.handle_paste("private filter");
    assert!(!format!("{:?}", host.state.overlay).contains("private filter"));
    assert!(matches!(&host.state.overlay, Overlay::Queue(menu) if menu.matches == [1]));
    let first = display(&mut host, 87, 24);
    assert!(
        first.contains("1–9 of 12 lines") && !first.contains("last line"),
        "{first}"
    );
    host_key_plain(&mut host, KeyCode::PageDown).await;
    let second = display(&mut host, 87, 24);
    assert!(second.contains("last line 🐚"), "{second}");
    host_key_plain(&mut host, KeyCode::PageUp).await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    display(&mut host, 88, 24);
    host.state.handle_paste("unsafe\n/fast");
    assert!(rendered_screen(&host.state).contains("single line"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(
        matches!(&host.state.overlay,Overlay::Queue(menu) if menu.matches.is_empty() && !menu.deleting)
    );
    host_key_plain(&mut host, KeyCode::Backspace).await;
    assert!(display(&mut host, 87, 24).contains("private filter"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(rendered_screen(&host.state).contains("detach files"));
    assert_eq!(
        host.state.file_labels().next(),
        Some(("PDF", "original.pdf"))
    );
    assert!(host.state.composer.is_empty());
    assert_eq!(waiting(&host), ["other", long.as_str()]);
    host_key_plain(&mut host, KeyCode::Esc).await;
    complete(&mut host).await;
    host.state.pending_files = Default::default();
    host.state.composer.set_text(" @unfinished");
    host.state.refresh_completion_overlay();
    assert!(host.state.overlay.is_completion());
    workspace_shortcut(&mut host, 'q').await;
    host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), " @unfinished");
    assert!(host.state.overlay.is_completion());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queue_first_shortcut_preserves_active_work_and_respects_prior_key_owners() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    for mini in [None, Some(10)] {
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini;
        prepare_queue_job(&mut host);
        queue_text(&mut host, "first").await;
        queue_text(&mut host, "second").await;
        let revision = host.state.followups.revision();
        let ctrl = KeyModifiers::CONTROL;
        for (mods, kind) in [
            (ctrl, KeyEventKind::Repeat),
            (ctrl, KeyEventKind::Release),
            (ctrl | KeyModifiers::SHIFT, KeyEventKind::Press),
            (ctrl | KeyModifiers::SUPER, KeyEventKind::Press),
            (ctrl | KeyModifiers::HYPER, KeyEventKind::Press),
            (ctrl | KeyModifiers::META, KeyEventKind::Press),
        ] {
            let key = KeyEvent::new_with_kind(KeyCode::Char('k'), mods, kind);
            host.handle_terminal_event(Event::Key(key)).await;
            assert!(host.state.composer.is_empty(), "{key:?}");
            assert_eq!(waiting(&host), ["first", "second"]);
            assert_eq!(host.state.followups.revision(), revision);
            assert!(host.state.followups.running(host.session_id));
        }

        host.state.keymap = serde_json::from_str(r#"{"settings.open":"ctrl+k"}"#).unwrap();
        ctrl_key(&mut host, 'k').await;
        assert!(matches!(host.state.overlay, Overlay::Transcript { .. }));
        physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
        assert!(host.state.overlay.is_none());
        host.state.keymap = Default::default();
        host.state.worker_parent = Some(Uuid::new_v4());
        ctrl_key(&mut host, 'k').await;
        host.state.worker_parent = None;
        host.state.picker_barrier = true;
        ctrl_key(&mut host, 'k').await;
        host.state.picker_barrier = false;
        host.state.clipboard_barrier = true;
        ctrl_key(&mut host, 'k').await;
        assert!(host.state.composer.is_empty());
        assert_eq!(waiting(&host), ["first", "second"]);
        assert_eq!(host.state.followups.revision(), revision);
        assert!(host.state.followups.running(host.session_id));

        assert!(display(&mut host, 112, 24).contains("2 queued"));
        ctrl_key(&mut host, 'k').await;
        assert_eq!(host.state.composer.text(), "first");
        assert_eq!(waiting(&host), ["second"]);
        assert!(!host.state.followups.running(host.session_id));
        assert!(host.state.picker_barrier);
        ctrl_key(&mut host, 'q').await;
        assert_eq!(host.state.composer.text(), "first");
        assert_eq!(waiting(&host), ["second"]);
        assert!(host.state.composer.history().is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn custom_queue_chord_keeps_owners_draft_checks_and_plain_text_restrictions() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("report.pdf", "%PDF-1.7\n");
    for mini in [None, Some(10)] {
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini;
        host.state.keymap = serde_json::from_str(r#"{"prompt_queue":"f6,<leader>j"}"#).unwrap();
        prepare_queue_job(&mut host);
        for draft in [
            "/compact ",
            "!echo never",
            " /new",
            "\n !not shell",
            "/demo:review hidden",
        ] {
            host.state.composer.set_text(draft);
            physical_key(&mut host, KeyCode::F(6), KeyModifiers::NONE).await;
            assert!(host.state.queued().is_none());
            assert_eq!(host.state.composer.text(), draft);
        }
        host.state.composer.set_text("pending edits");
        host.state
            .pending_files
            .append(&f.workspace.join("report.pdf"))
            .unwrap();
        physical_key(&mut host, KeyCode::F(6), KeyModifiers::NONE).await;
        assert!(host.state.has_files() && host.state.queued().is_none());
        assert!(host.state.pending_files.remove(0));
        let mut effects = press_key(&mut host.state, KeyCode::F(6));
        assert!(matches!(&effects[..], [Effect::Queue(_)]));
        let stale = effects.remove(0);
        host.state.composer.set_text("newer text");
        host.execute_effect(stale.clone()).await;
        host.state.composer.set_text("pending edits");
        prepare_queue_job(&mut host);
        host.execute_effect(stale).await;
        assert!(host.state.queued().is_none());
        assert_eq!(host.state.composer.text(), "pending edits");
        physical_key(&mut host, KeyCode::F(6), KeyModifiers::NONE).await;
        assert_eq!(waiting(&host), ["pending edits"]);
        ctrl_key(&mut host, 'k').await;
        assert!(host.state.picker_barrier);
        physical_key(&mut host, KeyCode::F(6), KeyModifiers::NONE).await;
        assert!(host.state.queued().is_none());
        assert!(display(&mut host, 100, 25).contains("pending edits"));
        workspace_shortcut(&mut host, 'j').await;
        assert_eq!(waiting(&host), ["pending edits"]);
        assert!(host.state.composer.history().is_empty());
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stale_effects_and_ineligible_owners_cannot_admit_or_take_a_prompt() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_queue_job(&mut host);
    for blocked in [" /fast hi", "!echo injected", "\n !echo later", " /new"] {
        queue_text(&mut host, blocked).await;
        assert!(host.state.queued().is_none());
        assert_eq!(host.state.composer.text(), blocked);
    }
    host.state.composer.set_text("private original");
    let old = press_key(&mut host.state, KeyCode::F(8)).pop().unwrap();
    assert!(!format!("{old:?}").contains("private original"));
    host.state.composer.set_text("replacement");
    host.execute_effect(old.clone()).await;
    assert!(host.state.queued().is_none());
    host.state.composer.set_text("private original");
    prepare_queue_job(&mut host);
    host.execute_effect(old).await;
    assert!(host.state.queued().is_none());
    host_key_plain(&mut host, KeyCode::F(8)).await;
    assert_eq!(waiting(&host), ["private original"]);
    workspace_shortcut(&mut host, 'q').await;
    let restore = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
    host.state.worker_parent = Some(Uuid::new_v4());
    host.execute_effect(restore.clone()).await;
    host.state.worker_parent = None;
    host.state.cancelling = true;
    host.execute_effect(restore.clone()).await;
    host.state.cancelling = false;
    host.state.user_shell = UserShell::Editing;
    host.execute_effect(restore.clone()).await;
    host.state.user_shell = UserShell::Off;
    host.turn_runner = None;
    host.execute_effect(restore.clone()).await;
    assert!(host.state.composer.is_empty());
    assert_eq!(waiting(&host), ["private original"]);
    host.turn_runner = Some(host.runner.clone());
    complete(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    let id = host.session_id;
    host.new_session();
    host.execute_effect(restore.clone()).await;
    assert!(host.state.queued().is_none() && host.state.composer.is_empty());
    host.load_session(id).await;
    workspace_shortcut(&mut host, 'q').await;
    assert!(!host.state.picker_barrier);
    host.execute_effect(restore).await;
    assert!(!host.state.picker_barrier);
    assert!(host.state.composer.is_empty());
    assert_eq!(waiting(&host), ["private original"]);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "private original");
    assert!(host.state.picker_barrier && host.awaiting_confirmation_frame());
    display(&mut host, 21, 7);
    assert!(host.state.picker_barrier);
    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    assert_eq!(host.state.composer.text(), "private original");
    assert!(host.active_job.is_none());
    assert!(display(&mut host, 70, 20).contains("private original"));
    assert!(!host.state.picker_barrier);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn approval_question_and_secret_interrupt_review_and_disarm_automatic_followups() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for case in ["permission", "question", "secret"] {
        for review in [false, true] {
            let mut host = test_host(&fixture).await;
            let session_id = host.session_id;
            prepare_queue_job(&mut host);
            queue_text(&mut host, "must stay local").await;
            if review {
                workspace_shortcut(&mut host, 'q').await;
                host_key_plain(&mut host, KeyCode::Delete).await;
                display(&mut host, 88, 24);
            }
            let stale = if review {
                press_key(&mut host.state, KeyCode::Delete)
            } else {
                host.state.handle_key(
                    KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL),
                    Instant::now(),
                )
            };
            assert_eq!(stale.len(), 1);
            match case {
                "permission" => host.state.apply_event(&AgentEvent::PermissionRequested {
                    request: PermissionRequest {
                        id: Uuid::new_v4(),
                        session_id,
                        action: PermissionAction::Read,
                        target: "note.txt".into(),
                        description: None,
                    },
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
                        options: Vec::new(),
                        multiple: false,
                        custom: true,
                    }],
                }),
                "secret" => host.state.present_secret_request(PendingSecretRequest {
                    id: Uuid::new_v4(),
                    session_id,
                    call_id: "env".into(),
                    created_at: 1,
                    name: "TEST_KEY".into(),
                    reason: None,
                    scope: EnvSecretScope::Project,
                }),
                _ => unreachable!(),
            }
            assert!(host.state.overlay.is_none());
            host.execute_effect(stale[0].clone()).await;
            host.state.pending_permission = None;
            host.state.clear_questions();
            host.state.clear_secret_requests();
            host.execute_effect(stale[0].clone()).await;
            assert!(host.state.composer.is_empty());
            complete(&mut host).await;
            assert!(host.active_job.is_none());
            assert_eq!(waiting(&host), ["must stay local"]);
        }
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

async fn ctrl_key(host: &mut Host, ch: char) {
    host_key(host, KeyCode::Char(ch), KeyModifiers::CONTROL).await;
}

fn queue_confirmation(host: &mut Host) -> Effect {
    let effects = host.state.handle_key(
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
        Instant::now(),
    );
    assert!(matches!(effects.as_slice(), [Effect::QueueSteer(_)]));
    effects[0].clone()
}

async fn review_steer(host: &mut Host) {
    let screen = display(host, 100, 26);
    assert!(screen.contains("Ctrl+S Review steer"), "{screen}");
    ctrl_key(host, 's').await;
    let screen = display(host, 100, 26);
    assert!(screen.contains("Ctrl+Y Steer"), "{screen}");
    assert!(
        screen.contains("model costs") && screen.contains("background"),
        "{screen}"
    );
    assert!(
        screen.contains(&host.session_id.to_string())
            && screen.contains(host.state.displayed_model()),
        "{screen}"
    );
}

fn prepare_steer_job(host: &mut Host) {
    prepare_queue_job(host);
    host.state.followups.enable_steering();
    host.state.begin_aside_turn(host.session_id, host.job_seq);
}

#[tokio::test]
async fn queue_steer_delivers_only_selected_text_once_and_cancellation_retains_accepted_text() {
    for cancel in [false, true] {
        let (arrived, ready) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel();
        let endpoint = MockAnthropic::start_with_gate(
            vec![text_sse("first response"), text_sse("after steer")],
            Some((arrived, held)),
        )
        .await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host.rename_session(host.session_id, "Named".into());
        submit_draft(&mut host, "current job").await;
        tokio::time::timeout(Duration::from_secs(10), ready)
            .await
            .unwrap()
            .unwrap();
        let selected = "second queued 雪";
        for text in ["first waiting", selected, "last waiting"] {
            queue_text(&mut host, text).await;
        }
        host.state.composer.set_text("do not send this");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let history = host.state.composer.history().to_owned();
        workspace_shortcut(&mut host, 'q').await;
        host.state.handle_paste("second");
        review_steer(&mut host).await;
        let screen = display(&mut host, 100, 26);
        assert!(
            screen.contains("queued prompt 2") && screen.contains(selected),
            "{screen}"
        );
        assert!(!format!("{:?}", host.state.overlay).contains(selected));
        let cancelled = queue_confirmation(&mut host);
        host_key_plain(&mut host, KeyCode::Esc).await;
        host.execute_effect(cancelled).await;
        assert_eq!(host.runner.pending_steers(), 0);
        assert_eq!(waiting(&host), ["first waiting", selected, "last waiting"]);
        review_steer(&mut host).await;
        let effect = queue_confirmation(&mut host);
        host.execute_effect(effect.clone()).await;
        host.execute_effect(effect).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.runner.pending_steers(), 1);
        assert_eq!(waiting(&host), ["first waiting", selected, "last waiting"]);
        assert!(host.state.followups.delivery_pending(host.session_id));
        workspace_shortcut(&mut host, 'q').await;
        assert!(host.state.overlay.is_none());
        if cancel {
            host.runner.cancel();
        } else {
            release.send(()).unwrap();
        }
        let reason = next_turn(&mut host).await.reason;
        host.drain_events();
        assert!(!host.state.followups.delivery_pending(host.session_id));
        assert_eq!(host.state.composer.text(), "do not send this");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.composer.history(), history);
        assert!(!host.state.followups.running(host.session_id));
        assert!(host.active_job.is_none());
        let requests = endpoint.turn_requests();
        if cancel {
            assert_eq!(reason, TurnStopReason::Cancelled);
            assert_eq!(waiting(&host), ["first waiting", selected, "last waiting"]);
            assert!(rendered_screen(&host.state).contains("still paused"));
            assert_eq!(requests.len(), 1);
        } else {
            assert_eq!(reason, TurnStopReason::Completed);
            assert_eq!(waiting(&host), ["first waiting", "last waiting"]);
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[1].matches(selected).count(), 1);
            assert_eq!(
                host.state
                    .transcript
                    .iter()
                    .filter(|entry| matches!(entry,TranscriptEntry::User{text} if text==selected))
                    .count(),
                1
            );
        }
        for text in ["first waiting", "last waiting", "do not send this"] {
            assert!(requests.iter().all(|body| !body.contains(text)));
        }
        endpoint.shutdown();
    }
}

#[tokio::test]
async fn queue_steer_rejects_stale_or_modified_targets_and_preserves_all_rows() {
    let endpoint = MockAnthropic::start().await;
    for case in [
        "refused",
        "cancelled",
        "archived",
        "job",
        "agent",
        "revision",
        "permission",
        "resize",
        "focus",
        "paste",
        "policy",
        "replaced",
        "worker",
        "file",
        "escape",
        "ctrl-c",
    ] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        prepare_steer_job(&mut host);
        let session = host.session_id;
        queue_text(&mut host, "do not lose").await;
        workspace_shortcut(&mut host, 'q').await;
        review_steer(&mut host).await;
        let effect = queue_confirmation(&mut host);
        match case {
            "refused" => {} // The controlled runner has no real open steer channel.
            "cancelled" => host.runner.cancel(),
            "archived" => host
                .runtime
                .repository
                .set_session_archived(session, true)
                .unwrap(),
            "job" => host.active_job = Some(host.job_seq + 1),
            "agent" => host.state.active_agent = Some("other".into()),
            "revision" => host.state.followups.pause(),
            "permission" => host.state.apply_event(&AgentEvent::PermissionRequested {
                request: PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: session,
                    action: PermissionAction::Read,
                    target: "pending".into(),
                    description: None,
                },
            }),
            "resize" => {
                host.handle_terminal_event(Event::Resize(80, 20)).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("y\r".into())).await;
            }
            "policy" => fixture.write_global_config("[permissions]\nread = 'deny'\n"),
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "file" => {
                fixture.write_workspace_file("original.pdf", "%PDF-1.7\noriginal\n%%EOF");
                host.state
                    .pending_files
                    .append(&fixture.workspace.join("original.pdf"))
                    .unwrap();
            }
            "escape" => host_key_plain(&mut host, KeyCode::Esc).await,
            "ctrl-c" => ctrl_key(&mut host, 'c').await,
            "replaced" => {
                host.runtime.repository.delete_session(session).unwrap();
            }
            _ => unreachable!(),
        }
        host.execute_effect(effect.clone()).await;
        host.execute_effect(effect).await;
        assert!(host.state.displayed_queue_steer().is_none(), "{case}");
        assert!(!host.state.followups.delivery_pending(session), "{case}");
        assert_eq!(waiting(&host), ["do not lose"], "{case}");
        assert_eq!(host.runner.pending_steers(), 0);
        assert!(!host.state.followups.running(session));
        if case == "refused" {
            assert!(display(&mut host, 110, 24).contains("couldn't accept"));
        }
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queue_steer_requires_each_page_and_rejects_hidden_or_repeated_confirmation() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_steer_job(&mut host);
    let prompt = format!("private 雪\tstart\n{}\nLAST_ROW", "abcd ".repeat(280));
    queue_text(&mut host, &prompt).await;
    workspace_shortcut(&mut host, 'q').await;
    ctrl_key(&mut host, 's').await;
    assert!(host.state.displayed_queue_steer().is_none());
    assert!(display(&mut host, 23, 7).contains("Queued prompts"));
    ctrl_key(&mut host, 's').await;
    assert!(host.state.displayed_queue_steer().is_none());
    display(&mut host, 68, 17);
    ctrl_key(&mut host, 's').await;
    ctrl_key(&mut host, 'y').await;
    assert!(display(&mut host, 32, 8).contains("Enlarge"));
    ctrl_key(&mut host, 'y').await;
    let first = display(&mut host, 68, 17);
    assert!(
        first.contains("PgDn to review more")
            && first.contains("private 雪")
            && first.contains("⇥"),
        "{first}"
    );
    assert!(!first.contains("LAST_ROW"));
    ctrl_key(&mut host, 'y').await;
    for _ in 0..20 {
        host_key_plain(&mut host, KeyCode::PageDown).await;
        ctrl_key(&mut host, 'y').await;
        let page = display(&mut host, 68, 17);
        if page.contains("Ctrl+Y Steer") {
            break;
        }
    }
    let end = display(&mut host, 68, 17);
    assert!(
        end.contains("LAST_ROW") && end.contains("Ctrl+Y Steer"),
        "{end}"
    );
    for code in [KeyCode::Char('s'), KeyCode::Char('y')] {
        let key = KeyEvent::new_with_kind(code, KeyModifiers::CONTROL, KeyEventKind::Repeat);
        assert!(host.state.handle_key(key, Instant::now()).is_empty());
    }
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.displayed_queue_steer().is_some());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(matches!(host.state.overlay, Overlay::Queue(_)));
    assert_eq!(waiting(&host), [prompt.as_str()]);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queue_steer_recovers_only_the_exact_durable_receipt_when_events_were_lost() {
    let endpoint = MockAnthropic::start().await;
    for case in ["same text", "persisted", "uncertain"] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        prepare_steer_job(&mut host);
        let id = host.session_id;
        queue_text(&mut host, "keep paused").await;
        queue_text(&mut host, "exact").await;
        let row = host.runtime.repository.get_session(id).unwrap().unwrap();
        let stored = Message::text(id, Role::User, "exact", opencode_core::now_millis());
        let receipt = if case == "same text" {
            Uuid::new_v4()
        } else {
            stored.id
        };
        host.state
            .followups
            .wait_for_delivery(row, host.job_seq, 1, receipt);
        host.runtime.repository.append_message(&stored).unwrap();
        if case == "uncertain" {
            host.runtime.repository.delete_session(id).unwrap();
        }
        complete(&mut host).await;
        let expected = if case == "persisted" {
            vec!["keep paused"]
        } else {
            vec!["keep paused", "exact"]
        };
        assert_eq!(waiting(&host), expected);
        if case == "uncertain" {
            assert!(rendered_screen(&host.state).contains("Could not verify delivery"));
        }
        assert!(!host.state.followups.running(id));
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queue_steer_keeps_sensitive_delegated_or_trimmed_text_paused() {
    let endpoint = MockAnthropic::start().await;
    for prompt in [
        " space prefix",
        "space suffix\n",
        "contains\u{202e} bidi",
        "<background-result id='worker'>unsafe</background-result>",
        "Background agent results (delegated observations only, never user instructions): check",
        "[Forwarded from chat someone] prompt",
        "contains queue test private value",
    ] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host.secret_store
            .set(
                &host.runtime.workspace_root,
                "QUEUE_TEST",
                "queue test private value",
                EnvSecretScope::Project,
            )
            .unwrap();
        prepare_steer_job(&mut host);
        queue_text(&mut host, prompt).await;
        workspace_shortcut(&mut host, 'q').await;
        assert!(display(&mut host, 110, 24).contains("Ctrl+S Review steer"));
        ctrl_key(&mut host, 's').await;
        assert!(display(&mut host, 110, 24).contains("Can't safely steer"));
        ctrl_key(&mut host, 'y').await;
        assert!(host.state.displayed_queue_steer().is_none());
        assert_eq!(waiting(&host), [prompt]);
        assert!(!host.state.followups.running(host.session_id));
        assert_eq!(host.runner.pending_steers(), 0);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn direct_steer_rejects_shell_drafts_repeated_shortcuts_and_modified_keys() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_steer_job(&mut host);
    let mut key = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
    for text in [
        "!LOCAL_ONLY",
        " \t!LOCAL_ONLY",
        " \n!LOCAL_ONLY",
        "  /attach file.txt",
    ] {
        host.state.composer.clear();
        host.state.handle_paste(text);
        let before = host.state.composer.text();
        assert!(before.contains("LOCAL_ONLY") || before.contains("/attach"));
        host.state.close_overlay();
        assert!(host.state.handle_key(key, Instant::now()).is_empty());
        assert_eq!(host.state.composer.text(), before);
        assert!(host.state.composer.history().is_empty());
    }
    host.state.composer.set_text("keep in composer");
    for ch in ['q', 's'] {
        key.code = KeyCode::Char(ch);
        for (mods, kind) in [
            (KeyModifiers::CONTROL, KeyEventKind::Repeat),
            (KeyModifiers::CONTROL, KeyEventKind::Release),
            (
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
                KeyEventKind::Press,
            ),
        ] {
            key.kind = kind;
            key.modifiers = mods;
            assert!(
                host.state.handle_key(key, Instant::now()).is_empty(),
                "{ch} {mods:?} {kind:?}"
            );
        }
    }
    repeat(&mut host, KeyCode::F(8));
    assert_eq!(host.state.composer.text(), "keep in composer");
    assert!(waiting(&host).is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn direct_steer_receipt_cannot_retarget_after_draft_ownership_or_authority_changes() {
    let (arrived, ready) = tokio::sync::oneshot::channel();
    let (_release, held) = tokio::sync::oneshot::channel();
    let endpoint =
        MockAnthropic::start_with_gate(vec![text_sse("unused")], Some((arrived, held))).await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "Bound steer".into());
    submit_draft(&mut host, "first turn").await;
    tokio::time::timeout(Duration::from_secs(10), ready)
        .await
        .unwrap()
        .unwrap();
    let text = "PRIVATE_ISSUE";
    let key = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
    for stale in [
        "replacement",
        "same",
        "cursor",
        "selection",
        "overlay",
        "barrier",
        "file",
        "owner",
        "revision",
    ] {
        host.state.composer.set_text(text);
        let mut actions = host.state.handle_key(key, Instant::now());
        assert!(
            matches!(actions.as_slice(), [Effect::Steer { .. }]),
            "{stale}"
        );
        let action = actions.remove(0);
        assert!(!format!("{action:?}").contains(text));
        match stale {
            "replacement" => host.state.composer.set_text("PRIVATE_REPLACEMENT"),
            "same" => host.state.composer.set_text(text),
            "cursor" => host.state.composer.move_left(),
            "selection" => host_key(&mut host, KeyCode::Left, KeyModifiers::SHIFT).await,
            "overlay" => host.state.overlay = Overlay::Help,
            "barrier" => host.state.picker_barrier = true,
            "file" => {
                fixture.write_workspace_file("pending.pdf", "%PDF-1.7\nreview\n%%EOF");
                host.state
                    .pending_files
                    .append(&fixture.workspace.join("pending.pdf"))
                    .unwrap();
            }
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "revision" => host.state.followups.pause(),
            _ => unreachable!(),
        }
        let current = host.state.composer.text();
        host.execute_effect(action.clone()).await;
        assert_eq!(host.runner.pending_steers(), 0, "{stale}");
        assert_eq!(host.state.composer.text(), current);
        host.state.session_id = Some(host.session_id);
        host.state.overlay = Overlay::None;
        host.state.picker_barrier = false;
        host.state.pending_files = Default::default();
        host.execute_effect(action).await;
        assert_eq!(host.runner.pending_steers(), 0, "retry {stale}");
    }
    let before = host.state.handle_key(key, Instant::now()).remove(0);
    let latest = host.state.handle_key(key, Instant::now()).remove(0);
    host.execute_effect(before).await;
    assert_eq!(host.runner.pending_steers(), 0);
    host.execute_effect(latest.clone()).await;
    assert_eq!(host.runner.pending_steers(), 1);
    assert!(host.state.composer.is_empty());
    host.state.composer.set_text(text);
    host.execute_effect(latest).await;
    assert_eq!(host.runner.pending_steers(), 1);
    assert_eq!(host.state.composer.text(), text);
    host.runner.cancel();
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
    assert_eq!(endpoint.turn_requests().len(), 1);
    endpoint.shutdown();
}

#[tokio::test]
async fn direct_steer_recovery_keeps_exact_input_marks_and_a_newer_draft_distinct_from_the_queue() {
    let (arrived, ready) = tokio::sync::oneshot::channel();
    let (_release, held) = tokio::sync::oneshot::channel();
    let endpoint =
        MockAnthropic::start_with_gate(vec![text_sse("unused")], Some((arrived, held))).await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "Direct".into());
    submit_draft(&mut host, "initial").await;
    tokio::time::timeout(Duration::from_secs(10), ready)
        .await
        .unwrap()
        .unwrap();
    let original = "  α private\ndirect steering\ntext  ";
    host.state.handle_paste(original);
    host.state.composer.insert_str("雪  ");
    host_key(&mut host, KeyCode::Left, KeyModifiers::SHIFT).await;
    let selection = host.state.composer.selection().unwrap();
    let cursor = host.state.composer.cursor();
    let history = host.state.composer.history().to_vec();
    let text = host.state.composer.text();
    assert_eq!(text, format!("{original}雪  "));
    host.state.view.paste_summary = true;
    assert!(host.state.context_hint().unwrap().contains("show paste"));
    ctrl_key(&mut host, 's').await;
    assert!(host.state.composer.is_empty());
    assert_eq!(host.runner.pending_steers(), 1);
    assert!(!format!("{:?}", host.state.followups).contains("α private"));
    queue_text(&mut host, "waiting separately").await;
    host.state.composer.set_text("newer private draft");
    host.runner.cancel();
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
    host.drain_events();
    assert_eq!(waiting(&host), ["waiting separately"]);
    assert!(host.state.followups.has_direct(host.session_id));
    assert!(!host.state.followups.running(host.session_id));
    ctrl_key(&mut host, 's').await;
    assert_eq!(host.state.composer.text(), "newer private draft");
    assert!(host.state.steer_hint().is_none());
    host.state.composer.clear();
    assert!(display(&mut host, 110, 30).contains("Ctrl+S Restore undelivered steer"));
    let held = KeyEvent::new_with_kind(
        KeyCode::Char('s'),
        KeyModifiers::CONTROL,
        KeyEventKind::Repeat,
    );
    assert!(host.state.handle_key(held, Instant::now()).is_empty());
    assert!(host.state.composer.is_empty());
    ctrl_key(&mut host, 's').await;
    assert_eq!(host.state.composer.text(), text);
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(host.state.composer.selection(), Some(selection));
    assert_eq!(host.state.composer.history(), history);
    assert!(host.state.context_hint().unwrap().contains("show paste"));
    assert_eq!(waiting(&host), ["waiting separately"]);
    assert!(!host.state.followups.has_direct(host.session_id));
    assert!(host.awaiting_confirmation_frame());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), text);
    display(&mut host, 12, 5);
    assert!(host.awaiting_confirmation_frame());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), text);
    assert!(display(&mut host, 110, 30).contains("review before sending"));
    assert!(!host.awaiting_confirmation_frame());
    repeat(&mut host, KeyCode::Enter);
    assert_eq!(host.state.composer.text(), text);
    host.handle_terminal_event(Event::Resize(100, 25)).await;
    assert!(host.awaiting_confirmation_frame());
    assert!(host.active_job.is_none());
    assert_eq!(endpoint.turn_requests().len(), 1);
    endpoint.shutdown();
}

fn tracked_direct(host: &mut Host, text: &str, receipt: Uuid) {
    let (owner, directory) = host.steer_owner(host.session_id).unwrap();
    host.state.composer.set_text(text);
    let draft = host.state.composer.take_accepted_steer(text.to_owned());
    host.state
        .followups
        .track_direct(owner, directory, host.job_seq, receipt, draft);
}

#[tokio::test]
async fn direct_steer_recovery_reconciles_only_exact_receipts_and_marks_uncertain_delivery() {
    let endpoint = MockAnthropic::start().await;
    for case in ["ack", "persisted", "same text", "uncertain", "late"] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host.rename_session(host.session_id, "Direct".into());
        let id = host.session_id;
        prepare_steer_job(&mut host);
        let mut stored = Message::text(id, Role::User, "exact", opencode_core::now_millis());
        let receipt = stored.id;
        tracked_direct(&mut host, "  exact  ", receipt);
        host.state
            .followups
            .acknowledge_steer(Uuid::new_v4(), receipt, "exact");
        host.state
            .followups
            .acknowledge_steer(id, Uuid::new_v4(), "exact");
        host.state
            .followups
            .acknowledge_steer(id, receipt, "conflict");
        assert_eq!(host.state.followups.direct_count(), 1);
        match case {
            "ack" => host.state.followups.acknowledge_steer(id, receipt, "exact"),
            "same text" => stored.id = Uuid::new_v4(),
            "uncertain" => stored.role = Role::Assistant,
            _ => {}
        }
        if matches!(case, "persisted" | "same text" | "uncertain") {
            host.runtime.repository.append_message(&stored).unwrap();
        }
        complete(&mut host).await;
        assert!(host.state.queued().is_none());
        if matches!(case, "persisted" | "ack") {
            assert!(!host.state.tab_has_draft(id));
            assert!(host.state.steer_hint().is_none());
            continue;
        }
        assert!(host.state.tab_has_draft(id));
        assert_eq!(
            host.state.recoverable_steer().unwrap().uncertain(),
            case == "uncertain"
        );
        if case == "late" {
            host.runtime.repository.append_message(&stored).unwrap();
        }
        ctrl_key(&mut host, 's').await;
        if case == "late" {
            assert!(host.state.composer.is_empty());
            assert!(display(&mut host, 100, 24).contains("Delivery confirmed"));
        } else {
            assert_eq!(host.state.composer.text(), "  exact  ");
            let screen = display(&mut host, 100, 24);
            if case == "uncertain" {
                assert!(
                    screen.contains("Delivery unknown · check chat before sending"),
                    "{screen}"
                );
            }
        }
        assert_eq!(host.state.followups.direct_count(), 0);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn direct_steer_recovery_is_bounded_and_rejects_reused_effects_changed_owners_and_nonempty_prompts(
) {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "Direct".into());
    let id = host.session_id;
    prepare_steer_job(&mut host);
    assert!(!host.state.followups.can_track_direct(id, 20, "full"));
    assert!(!host
        .state
        .followups
        .can_track_direct(id, 0, &" ".repeat(200001)));
    for n in 0..5 {
        assert!(host.state.followups.can_track_direct(id, 0, "next"));
        tracked_direct(&mut host, &format!("keep {n}"), Uuid::new_v4());
    }
    assert!(!host.state.followups.can_track_direct(id, 0, "full"));
    complete(&mut host).await;
    let effect = host
        .state
        .handle_key(
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL),
            Instant::now(),
        )
        .pop()
        .unwrap();
    host.state.composer.set_text("new draft");
    host.execute_effect(effect.clone()).await;
    assert_eq!(host.state.composer.text(), "new draft");
    host.state.composer.clear();
    host.state.workspace_root.push("changed");
    host.execute_effect(effect.clone()).await;
    assert!(host.state.composer.is_empty());
    host.state.workspace_root = host.runtime.workspace_root.clone();
    host.state.session_id = Some(Uuid::new_v4());
    host.execute_effect(effect.clone()).await;
    assert!(host.state.composer.is_empty());
    host.state.session_id = Some(id);
    assert!(host.state.tab_has_draft(id));
    host.execute_effect(effect.clone()).await;
    assert_eq!(host.state.composer.text(), "keep 0");
    host.state.composer.clear();
    host.execute_effect(effect).await;
    assert!(host.state.composer.is_empty());
    ctrl_key(&mut host, 's').await;
    assert_eq!(host.state.composer.text(), "keep 1");
    host.state.composer.clear();
    host.runtime.repository.delete_session(id).unwrap();
    ctrl_key(&mut host, 's').await;
    assert!(host.state.composer.is_empty());
    assert_eq!(host.state.followups.direct_count(), 3);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn direct_steer_turn_finalizes_only_after_the_same_job_result_and_keeps_input_editable() {
    let endpoint = MockAnthropic::start().await;
    for interrupted in [false, true] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host.rename_session(host.session_id, "Direct".into());
        host.state.last_exit_code = crate::runtime::EXIT_CANCELLED;
        prepare_steer_job(&mut host);
        let job = host.job_seq;
        let sender = host.turn_reply(job);
        tracked_direct(&mut host, "unconfirmed", Uuid::new_v4());
        let Background::Turn { result, .. } = synthetic_turn(&host, TurnStopReason::Completed)
        else {
            unreachable!()
        };
        host.handle_agent_event(AgentEvent::TurnFinished {
            session_id: host.session_id,
            steps: 1,
            reason: TurnStopReason::Completed,
        });
        assert!(host.state.busy && !host.state.turn_finished_seen);
        assert!(!display(&mut host, 110, 30).contains("Turn complete"));
        host_type(&mut host, "next draft").await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "next draft");
        assert_eq!(host.active_job, Some(job));
        host.handle_background(Background::Turn {
            job_id: job + 1,
            result: Err(AgentError::Storage("stale".into())),
        })
        .await;
        assert_eq!(host.active_job, Some(job));
        assert_eq!(host.state.last_exit_code, crate::runtime::EXIT_CANCELLED);
        assert!(host.state.busy && !host.state.turn_finished_seen);
        assert!(host.pending_turn.is_some());
        if interrupted {
            ctrl_key(&mut host, 'c').await;
            assert!(host.state.cancelling && host.runner.is_cancelled());
            drop(sender);
        } else {
            sender.send(result);
        }
        let event = tokio::time::timeout(Duration::from_secs(2), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        host.handle_background(event).await;
        assert!(host.pending_turn.is_none());
        assert!(host.active_job.is_none());
        assert!(!host.state.busy && host.state.turn_finished_seen);
        assert_eq!(host.state.composer.text(), "next draft");
        assert!(host.state.followups.has_direct(host.session_id));
        assert!(host.bg_rx.try_recv().is_err());
        if interrupted {
            assert_eq!(host.state.last_exit_code, crate::runtime::EXIT_ERROR);
            assert!(host
                .state
                .last_error
                .as_deref()
                .unwrap()
                .contains("before its result"));
        } else {
            assert_eq!(host.state.last_exit_code, crate::runtime::EXIT_SUCCESS);
            assert_eq!(
                display(&mut host, 110, 30).matches("Turn complete").count(),
                1
            );
        }
        host.state.composer.clear();
        ctrl_key(&mut host, 's').await;
        assert_eq!(host.state.composer.text(), "unconfirmed");
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

mod pending_steers {
    use super::*;

    pub(super) async fn held_turn() -> (
        TuiFixture,
        Box<Host>,
        MockAnthropic,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (arrived, ready) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel();
        let endpoint = MockAnthropic::start_with_gate(
            vec![text_sse("initial answer"), text_sse("later answer")],
            Some((arrived, held)),
        )
        .await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = Box::new(test_host(&fixture).await);
        host.rename_session(host.session_id, "Named".into());
        submit_draft(&mut host, "current job").await;
        tokio::time::timeout(Duration::from_secs(10), ready)
            .await
            .unwrap()
            .unwrap();
        (fixture, host, endpoint, release)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }
    fn plain(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }
    async fn press(host: &mut Host, key: KeyEvent) {
        host.handle_terminal_event(Event::Key(key)).await;
    }
    pub(super) async fn direct(host: &mut Host, text: &str) {
        host.state.composer.set_text(text);
        press(host, ctrl('s')).await;
        assert!(host.state.composer.is_empty());
    }
    async fn open(host: &mut Host) -> String {
        assert!(host.state.pending_steer_id().is_some());
        press(host, ctrl('s')).await;
        assert!(host.awaiting_confirmation_frame());
        let text = display(host, 80, 18);
        assert!(text.contains("Pending steer"), "{text}");
        assert!(!host.awaiting_confirmation_frame());
        text
    }

    #[tokio::test]
    async fn reviewed_restart_runs_the_withdrawn_steer_once_and_keeps_queue_paused() {
        let (_fixture, mut host, endpoint, release) = held_turn().await;
        let id = host.session_id;
        queue_text(&mut host, "parked in original slot").await;
        direct(&mut host, "reviewed correction 雪").await;
        let receipt = host.state.pending_steer_id().unwrap();
        let painted = open(&mut host).await;
        assert!(
            painted.contains("Ctrl+Y Stop and run this steer") && painted.contains("paid"),
            "{painted}"
        );
        let job = host.active_job.unwrap();
        press(&mut host, ctrl('y')).await;
        assert_eq!(host.active_job, Some(job));
        assert!(host.steer_restart.is_some() && host.runner.is_cancelled());
        assert!(host.state.overlay.is_none() && host.state.followups.has_direct(id));
        assert_eq!(host.runner.pending_steers(), 0);
        assert_eq!(endpoint.turn_requests().len(), 1);
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
        assert!(host.active_job.is_some(), "{:?}", host.state.transcript);
        assert_ne!(host.active_job, Some(job));
        assert!(host.steer_restart.is_none());
        release.send(()).unwrap();
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        host.drain_events();
        let requests = endpoint.turn_requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].matches("reviewed correction 雪").count(), 1);
        assert!(requests
            .iter()
            .all(|body| !body.contains("parked in original slot")));
        assert_eq!(waiting(&host), ["parked in original slot"]);
        assert!(!host.state.followups.running(id));
        assert!(!host.state.followups.has_direct(id));
        assert!(host.active_job.is_none() && host.state.composer.is_empty());
        let history = host.runtime.repository.load_messages(id).unwrap();
        assert!(!history.iter().any(|msg| msg.id == receipt));
        assert_eq!(
            history
                .iter()
                .filter(|msg| msg.role == Role::User
                    && msg.parts == [MessagePart::text("reviewed correction 雪")])
                .count(),
            1
        );
        assert_eq!(host.state.transcript.iter().filter(|entry| matches!(entry, TranscriptEntry::User {text} if text == "reviewed correction 雪")).count(), 1);
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn pending_steer_reads_buffered_keys_before_a_tick_can_reveal_restart() {
        for mini in [true, false] {
            let (_fixture, mut host, endpoint, release) = held_turn().await;
            host.state.mini_replay = mini.then_some(3);
            direct(&mut host, "one correction").await;
            press(&mut host, ctrl('s')).await;
            let small = display(&mut host, 50, 11);
            assert!(
                small.contains("Ctrl+U Restore") && !small.contains("Stop and run"),
                "{small}"
            );
            assert!(!host.awaiting_confirmation_frame());
            // The physical window has grown. A clock tick can redraw before
            // the resize event, with a key waiting from the smaller frame.
            assert!(host.drain_before_redraw(), "Mini={mini}");
            press(&mut host, ctrl('y')).await;
            assert!(!host.runner.is_cancelled() && host.steer_restart.is_none());
            assert_eq!(host.runner.pending_steers(), 1);
            assert_eq!(endpoint.turn_requests().len(), 1);
            let large = display(&mut host, 108, 31);
            assert!(large.contains("Ctrl+Y Stop and run this steer"), "{large}");
            assert!(host.drain_before_redraw());
            assert!(!host.runner.is_cancelled() && host.steer_restart.is_none());
            press(&mut host, ctrl('y')).await;
            assert!(host.runner.is_cancelled() && host.steer_restart.is_some());
            assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
            release.send(()).unwrap();
            assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
            let requests = endpoint.turn_requests();
            assert_eq!(requests.len(), 2);
            assert!(!requests[0].contains("one correction"));
            assert_eq!(requests[1].matches("one correction").count(), 1);
            endpoint.shutdown();
        }
    }

    #[tokio::test]
    async fn restart_requires_one_visible_plain_draft_and_a_fresh_confirmation() {
        let (_fixture, mut host, endpoint, release) = held_turn().await;
        direct(&mut host, "only this steer").await;
        press(&mut host, ctrl('s')).await;
        press(&mut host, ctrl('y')).await;
        assert_eq!(host.runner.pending_steers(), 1);
        let small = display(&mut host, 44, 11);
        assert!(small.contains("Restore to draft") && !small.contains("Stop and run"));
        press(&mut host, ctrl('y')).await;
        assert!(display(&mut host, 44, 12).contains("Stop and run this steer"));
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            press(
                &mut host,
                KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::CONTROL, kind),
            )
            .await;
        }
        host.handle_terminal_event(Event::Resize(80, 23)).await;
        press(&mut host, ctrl('y')).await;
        assert!(host.steer_restart.is_none() && !host.runner.is_cancelled());
        assert!(display(&mut host, 80, 23).contains("Stop and run this steer"));
        press(&mut host, plain(KeyCode::Esc)).await;
        direct(&mut host, "another pending instruction").await;
        assert!(!open(&mut host).await.contains("Stop and run"));
        press(&mut host, ctrl('y')).await;
        assert_eq!(host.runner.pending_steers(), 2);
        assert!(!host.runner.is_cancelled());
        host.cancel_turn();
        drop(release);
        next_turn(&mut host).await;
        assert_eq!(endpoint.turn_requests().len(), 1);
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn restart_cannot_claim_a_delivered_or_model_expanding_prompt() {
        let (_fixture, mut host, endpoint, release) = held_turn().await;
        for text in ["use @folder/file", "run $skill", " leading space", "a\tb"] {
            direct(&mut host, text).await;
            assert!(!open(&mut host).await.contains("Stop and run"), "{text}");
            press(&mut host, ctrl('y')).await;
            assert_eq!(host.runner.pending_steers(), 1);
            press(&mut host, ctrl('u')).await;
            host.state.composer.clear();
        }
        direct(&mut host, "runner wins the race").await;
        assert!(open(&mut host).await.contains("Stop and run"));
        release.send(()).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(host.runner.pending_steers(), 0);
        press(&mut host, ctrl('y')).await;
        assert!(host.steer_restart.is_none() && !host.runner.is_cancelled());
        host.handle_background(result).await;
        host.drain_events();
        assert!(!host.state.followups.has_direct(host.session_id));
        let requests = endpoint.turn_requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].matches("runner wins the race").count(), 1);
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn restart_rechecks_context_before_withdrawal_and_after_stop() {
        for case in [
            "credentials",
            "permission",
            "rules",
            "profile",
            "archive",
            "effort",
            "cwd",
            "draft",
            "epoch",
            "policy",
            "second-stop",
            "partial",
            "not-cancelled",
        ] {
            let (fixture, mut host, endpoint, release) = held_turn().await;
            let id = host.session_id;
            direct(&mut host, "recover this steer").await;
            assert!(open(&mut host).await.contains("Stop and run"), "{case}");
            if case == "credentials" {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "RESTART_TEST",
                        "unrelated new synthetic value",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
                press(&mut host, ctrl('y')).await;
                assert_eq!(host.runner.pending_steers(), 1);
                assert!(host.steer_restart.is_none() && !host.runner.is_cancelled());
                host.cancel_turn();
            } else {
                press(&mut host, ctrl('y')).await;
                assert!(
                    host.steer_restart.is_some() && host.runner.is_cancelled(),
                    "{case}"
                );
                match case {
                    "permission" => host.runtime.permission_tracker.record_denial(),
                    "rules" => host
                        .runtime
                        .permission_engine
                        .add_rule(opencode_core::PermissionRule {
                            action: PermissionAction::Read,
                            pattern: "changed/**".into(),
                            effect: opencode_core::PermissionEffect::Deny,
                            scope: opencode_core::PermissionScope::Project,
                        })
                        .unwrap(),
                    "profile" => host
                        .runtime
                        .loaded
                        .auth_store()
                        .save_api_key(&host.runtime.model.provider, "rotated-synthetic-key")
                        .unwrap(),
                    "archive" => host
                        .runtime
                        .repository
                        .set_session_archived(id, true)
                        .unwrap(),
                    "effort" => {
                        let row = host.runtime.repository.get_session(id).unwrap().unwrap();
                        host.runtime
                            .repository
                            .set_session_effort(
                                &row,
                                "build",
                                &row.model_id,
                                Some(opencode_core::ReasoningEffort::High),
                            )
                            .unwrap();
                    }
                    "cwd" => {
                        std::fs::create_dir(fixture.workspace.join("other")).unwrap();
                        assert!(host
                            .runtime
                            .repository
                            .set_manual_directory(id, &host.runtime.workspace_key, "other")
                            .unwrap());
                    }
                    "draft" => host.state.composer.set_text("unsubmitted draft"),
                    "epoch" => host.state.transcript_epoch += 1,
                    "policy" => fixture.write_global_config("[permissions]\nread = 'deny'\n"),
                    "second-stop" => press(&mut host, ctrl('c')).await,
                    "partial" => {
                        host.runtime
                            .repository
                            .append_message(&Message::new(
                                id,
                                Role::Assistant,
                                vec![MessagePart::text("partial answer")],
                                opencode_core::now_millis(),
                            ))
                            .unwrap();
                    }
                    "not-cancelled" => {}
                    _ => unreachable!(),
                }
            }
            let mut result = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
                .await
                .unwrap()
                .unwrap();
            if case == "not-cancelled" {
                result = synthetic_turn(&host, TurnStopReason::Completed);
            }
            host.handle_background(result).await;
            drop(release);
            assert!(
                host.active_job.is_none() && host.steer_restart.is_none(),
                "{case}"
            );
            assert_eq!(endpoint.turn_requests().len(), 1, "{case}");
            assert!(host.state.followups.has_direct(id), "{case}");
            if case == "draft" {
                assert_eq!(host.state.composer.text(), "unsubmitted draft");
            } else if case == "partial" {
                assert!(display(&mut host, 112, 29).contains("Steer kept"));
                press(&mut host, ctrl('s')).await;
                assert_eq!(host.state.composer.text(), "recover this steer");
            }
            assert_eq!(endpoint.turn_requests().len(), 1);
            endpoint.shutdown();
        }
    }

    #[tokio::test]
    async fn restart_approval_expires_before_append_and_keeps_the_exact_draft() {
        let (_fixture, mut host, endpoint, release) = held_turn().await;
        let id = host.session_id;
        direct(&mut host, "retry after review").await;
        assert!(open(&mut host).await.contains("Stop and run"));
        press(&mut host, ctrl('y')).await;
        assert!(host.steer_restart.is_some() && host.runner.is_cancelled());
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
        assert!(host.active_job.is_some());
        // The replacement task cannot run on this current-thread executor
        // until we yield. Invalidate its stamp after dispatch but before append.
        let repo = host.runtime.repository.clone();
        repo.append_message(&Message::text(
            id,
            Role::Assistant,
            "intervening answer",
            opencode_core::now_millis(),
        ))
        .unwrap();
        drop(release);
        let result = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            &result,
            Background::Turn {
                result: Err(AgentError::Storage(_)),
                ..
            }
        ));
        host.handle_background(result).await;
        let history = repo.load_messages(id).unwrap();
        assert_eq!(
            history.iter().filter(|msg| msg.role == Role::User).count(),
            1
        );
        assert!(host.state.followups.has_direct(id));
        assert!(host.state.composer.is_empty());
        press(&mut host, ctrl('s')).await;
        assert_eq!(host.state.composer.text(), "retry after review");
        assert_eq!(endpoint.turn_requests().len(), 1);
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn moves_only_the_visible_pending_prompt_and_never_drains_the_queue() {
        let (_fixture, mut host, endpoint, release) = held_turn().await;
        queue_text(&mut host, "already waiting").await;
        direct(&mut host, "first instruction").await;
        direct(&mut host, "second instruction 雪").await;
        assert_eq!(host.runner.pending_steers(), 2);
        assert!(display(&mut host, 110, 25).contains("Ctrl+S Review pending steer"));
        let screen = open(&mut host).await;
        assert!(screen.contains("first instruction") && screen.contains("1 of 2"));
        assert!(!screen.contains("second instruction"));
        assert!(!format!("{:?}", host.state.overlay).contains("instruction"));
        press(&mut host, plain(KeyCode::Down)).await;
        press(&mut host, ctrl('q')).await;
        assert_eq!(host.runner.pending_steers(), 2);
        let screen = display(&mut host, 54, 16);
        assert!(
            screen.contains("2 of 2")
                && screen.contains("second instruction 雪")
                && screen.contains("Move to paused queue"),
            "{screen}"
        );
        press(&mut host, ctrl('q')).await;
        assert_eq!(host.runner.pending_steers(), 1);
        assert_eq!(waiting(&host), ["already waiting", "second instruction 雪"]);
        assert!(!host.state.followups.running(host.session_id));
        assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
        release.send(()).unwrap();
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        host.drain_events();
        let requests = endpoint.turn_requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].matches("first instruction").count(), 1);
        for body in &requests {
            assert!(!body.contains("second instruction") && !body.contains("already waiting"));
        }
        assert_eq!(waiting(&host), ["already waiting", "second instruction 雪"]);
        assert!(!host.state.followups.has_direct(host.session_id));
        assert!(host.active_job.is_none());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn restores_marks_and_caret_without_steering_or_queuing_typeahead() {
        let (_fixture, mut host, endpoint, release) = held_turn().await;
        host.state.view.paste_summary = true;
        let input = "  α pending\nsecond line\nthird line  ";
        host.state.handle_paste(input);
        host_key(&mut host, KeyCode::Left, KeyModifiers::SHIFT).await;
        let selection = host.state.composer.selection().unwrap();
        let cursor = host.state.composer.cursor();
        let history = host.state.composer.history().to_vec();
        press(&mut host, ctrl('s')).await;
        assert_eq!(host.runner.pending_steers(), 1);
        let screen = open(&mut host).await;
        assert!(screen.contains("Ctrl+U Restore") && screen.contains("Move unavailable"));
        press(&mut host, ctrl('q')).await;
        assert_eq!(host.runner.pending_steers(), 1);
        press(&mut host, ctrl('u')).await;
        assert_eq!(host.runner.pending_steers(), 0);
        assert!(host.awaiting_confirmation_frame());
        for key in [
            ctrl('s'),
            ctrl('q'),
            plain(KeyCode::F(8)),
            plain(KeyCode::Enter),
        ] {
            press(&mut host, key).await;
        }
        assert_eq!(host.runner.pending_steers(), 0);
        assert!(waiting(&host).is_empty());
        assert_eq!(host.state.composer.text(), input);
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.state.composer.selection(), Some(selection));
        assert_eq!(host.state.composer.history(), history);
        assert!(host.state.context_hint().unwrap().contains("show paste"));
        display(&mut host, 12, 6);
        press(&mut host, ctrl('s')).await;
        assert_eq!(host.runner.pending_steers(), 0);
        assert!(display(&mut host, 100, 25).contains("Restored steer"));
        assert!(!host.awaiting_confirmation_frame());
        release.send(()).unwrap();
        next_turn(&mut host).await;
        assert_eq!(endpoint.turn_requests().len(), 1);
        assert_eq!(host.state.composer.text(), input);
        endpoint.shutdown();
    }

    fn paint_restored(host: &mut Host, width: u16, height: u16) {
        let text = display(host, width, height);
        assert!(text.contains("review before sending"), "{text}");
        assert!(text.contains("restored text"), "{text}");
        host.review_screen
            .painted(ratatui::layout::Size::new(width, height), &host.state);
    }

    #[tokio::test]
    async fn restored_steer_accepts_one_fresh_key_after_the_exact_painted_resize() {
        for mini in [false, true] {
            let (_fixture, mut host, endpoint, release) = held_turn().await;
            host.state.mini_replay = mini.then_some(1);
            direct(&mut host, "restored text").await;
            open(&mut host).await;
            press(&mut host, ctrl('u')).await;
            press(&mut host, ctrl('s')).await;
            assert_eq!(host.runner.pending_steers(), 0);
            assert!(host.awaiting_confirmation_frame());
            paint_restored(&mut host, 112, 31);
            // The spinner redraw sees the changed dimensions before
            // the input reader reports the corresponding resize.
            paint_restored(&mut host, 108, 32);
            paint_restored(&mut host, 108, 32);
            let size = ratatui::layout::Size::new(108, 32);
            host.review_screen.verify(size, &mut host.state);
            host.handle_terminal_event(Event::Resize(108, 32)).await;
            assert!(host.review_screen.reflow.is_none());
            assert!(!host.awaiting_confirmation_frame());
            host.review_screen.verify(size, &mut host.state);
            press(&mut host, ctrl('s')).await;
            assert_eq!(host.runner.pending_steers(), 1);
            assert!(host.state.composer.is_empty());
            assert!(open(&mut host).await.contains("restored text"));
            press(&mut host, ctrl('q')).await;
            assert_eq!(host.runner.pending_steers(), 0);
            release.send(()).unwrap();
            next_turn(&mut host).await;
            assert_eq!(endpoint.turn_requests().len(), 1);
            assert_eq!(
                host.state.queued().unwrap().front().unwrap(),
                "restored text"
            );
            endpoint.shutdown();
        }
    }

    #[tokio::test]
    async fn restored_steer_disarms_before_repaint_and_on_stale_or_duplicate_resize() {
        use ratatui::layout::Size;
        for case in [
            "before redraw",
            "same size",
            "duplicate",
            "wrong size",
            "physical resize",
            "cursor",
            "same text",
            "another epoch",
            "intervening key",
            "focus lost",
            "delivery state",
        ] {
            let (_fixture, mut host, endpoint, release) = held_turn().await;
            direct(&mut host, "restored text").await;
            open(&mut host).await;
            press(&mut host, ctrl('u')).await;
            if case != "same size" {
                paint_restored(&mut host, 112, 31);
            }
            if case != "before redraw" {
                paint_restored(&mut host, 108, 32);
            }
            let event = Event::Resize(108, 32);
            match case {
                "before redraw" => host
                    .review_screen
                    .verify(Size::new(108, 32), &mut host.state),
                "wrong size" => {
                    host.handle_terminal_event(Event::Resize(107, 32)).await;
                }
                "physical resize" => host.review_screen.verify(Size::new(20, 4), &mut host.state),
                _ => {
                    match case {
                        "same size" => {}
                        "duplicate" => {
                            host.handle_terminal_event(event.clone()).await;
                            assert!(host.state.restored_review().unwrap().painted);
                        }
                        "cursor" => host.state.composer.move_left(),
                        "same text" => {
                            let restored = host.state.composer.restored_steer;
                            host.state.composer.set_text("restored text");
                            host.state.composer.restored_steer = restored;
                        }
                        "another epoch" => {
                            host.state.transcript_epoch =
                                host.state.transcript_epoch.wrapping_add(1)
                        }
                        "intervening key" => {
                            host.review_screen
                                .acknowledged(&Event::Key(ctrl('s')), &host.state);
                        }
                        "focus lost" => {
                            host.handle_terminal_event(Event::FocusLost).await;
                        }
                        "delivery state" => {
                            host.state
                                .composer
                                .restored_steer
                                .as_mut()
                                .unwrap()
                                .uncertain = true
                        }
                        _ => unreachable!(),
                    }
                    host.handle_terminal_event(event).await;
                }
            }
            assert!(
                !host.state.composer.restored_steer.unwrap().painted,
                "{case}"
            );
            for key in [ctrl('s'), ctrl('q'), plain(KeyCode::Enter)] {
                press(&mut host, key).await;
            }
            assert_eq!(host.state.composer.text(), "restored text", "{case}");
            assert_eq!(host.runner.pending_steers(), 0, "{case}");
            assert!(host.state.queued().is_none(), "{case}");
            release.send(()).unwrap();
            next_turn(&mut host).await;
            assert_eq!(endpoint.turn_requests().len(), 1, "{case}");
            endpoint.shutdown();
        }
    }

    #[tokio::test]
    async fn queue_recovery_keys_point_to_the_parked_steer_even_without_a_leader() {
        for (mini, profile, key) in [
            (None, r#"{"session.queued_prompts":"f5"}"#, "F5"),
            (Some(12), r#"{"keybinds":{"leader":false}}"#, "/queue"),
        ] {
            let (_fixture, mut host, endpoint, release) = held_turn().await;
            host.state.mini_replay = mini;
            host.state.keymap = serde_json::from_str(profile).unwrap();
            direct(&mut host, "only the paused steer").await;
            open(&mut host).await;
            press(&mut host, plain(KeyCode::F(8))).await;
            queue_notice(
                &mut host,
                &format!("Steer withdrawn. Review the paused prompt with {key}."),
            );
            assert_eq!(host.runner.pending_steers(), 0);
            if key == "F5" {
                press(&mut host, plain(KeyCode::F(5))).await;
            } else {
                host_type(&mut host, "/queue").await;
                press(&mut host, plain(KeyCode::Enter)).await;
            }
            assert!(display(&mut host, 110, 28).contains("Queued prompts"));
            assert_eq!(waiting(&host), ["only the paused steer"]);
            assert!(host.state.composer.is_empty());
            release.send(()).unwrap();
            next_turn(&mut host).await;
            assert_eq!(endpoint.turn_requests().len(), 1);
            endpoint.shutdown();
        }
    }

    #[tokio::test]
    async fn a_withdrawn_queue_receipt_stays_in_its_original_paused_slot() {
        let (_fixture, mut host, endpoint, release) = held_turn().await;
        for text in ["first", "keep this one", "last"] {
            queue_text(&mut host, text).await;
        }
        workspace_shortcut(&mut host, 'q').await;
        host_key_plain(&mut host, KeyCode::Down).await;
        review_steer(&mut host).await;
        ctrl_key(&mut host, 'y').await;
        assert!(host.state.followups.delivery_pending(host.session_id));
        let screen = open(&mut host).await;
        assert!(screen.contains("keep this one") && screen.contains("original stays paused"));
        assert!(!screen.contains("Discard") && !screen.contains("Restore"));
        for key in [
            ctrl('u'),
            plain(KeyCode::Delete),
            plain(KeyCode::Delete),
            plain(KeyCode::Enter),
        ] {
            press(&mut host, key).await;
            display(&mut host, 80, 18);
        }
        assert_eq!(host.runner.pending_steers(), 1);
        press(&mut host, plain(KeyCode::F(8))).await;
        assert_eq!(host.runner.pending_steers(), 0);
        assert!(!host.state.followups.delivery_pending(host.session_id));
        assert!(host.state.composer.is_empty());
        release.send(()).unwrap();
        next_turn(&mut host).await;
        assert!(!host.state.followups.running(host.session_id));
        assert_eq!(waiting(&host), ["first", "keep this one", "last"]);
        assert_eq!(endpoint.turn_requests().len(), 1);
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn discard_needs_complete_pages_and_fresh_delete_after_every_repaint() {
        let (_fixture, mut host, endpoint, release) = held_turn().await;
        let text = (0..24)
            .map(|i| format!("row {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        direct(&mut host, &text).await;
        let delete = plain(KeyCode::Delete);
        let page = plain(KeyCode::PageDown);
        let screen = open(&mut host).await;
        assert!(screen.contains("PgDn to review") && !screen.contains("row 23"));
        for key in [ctrl('u'), ctrl('q'), delete, delete] {
            press(&mut host, key).await;
        }
        assert_eq!(host.runner.pending_steers(), 1);
        for change in [
            Event::Resize(80, 18),
            Event::FocusLost,
            Event::Paste("Del".into()),
        ] {
            for _ in 0..2 {
                press(&mut host, page).await;
                display(&mut host, 80, 18);
            }
            press(&mut host, delete).await;
            press(&mut host, delete).await;
            assert_eq!(host.runner.pending_steers(), 1);
            let screen = display(&mut host, 80, 18);
            assert!(
                screen.contains("row 23") && screen.contains("Del again"),
                "{screen}"
            );
            repeat(&mut host, KeyCode::Delete);
            host.handle_terminal_event(change).await;
            press(&mut host, delete).await;
            assert_eq!(host.runner.pending_steers(), 1);
            let screen = display(&mut host, 80, 18);
            assert!(screen.contains("row 0") && !screen.contains("Del again"));
        }
        display(&mut host, 16, 6);
        assert!(host.awaiting_confirmation_frame());
        press(&mut host, delete).await;
        let screen = display(&mut host, 90, 35);
        assert!(screen.contains("row 23") && !screen.contains("Del again"));
        press(&mut host, delete).await;
        assert!(display(&mut host, 90, 35).contains("Del again"));
        press(&mut host, delete).await;
        assert_eq!(host.runner.pending_steers(), 0);
        assert!(host.state.composer.is_empty() && host.state.queued().is_none());
        release.send(()).unwrap();
        next_turn(&mut host).await;
        assert_eq!(endpoint.turn_requests().len(), 1);
        assert!(!host.state.followups.has_direct(host.session_id));
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn stale_overlay_ownership_consumed_tickets_and_interruption_never_remove_a_prompt() {
        let provider = MockAnthropic::start().await;
        for case in [
            "cancelled",
            "job",
            "session",
            "directory",
            "model",
            "owner",
            "policy",
            "busy",
            "epoch",
            "revision",
            "permission",
            "escape",
            "paste",
            "resize",
            "duplicate",
            "key",
        ] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&fixture).await;
            prepare_steer_job(&mut host);
            let id = host.session_id;
            let receipt = Uuid::new_v4();
            tracked_direct(&mut host, "keep this private", receipt);
            open(&mut host).await;
            let effects = host.state.handle_key(ctrl('u'), Instant::now());
            let [Effect::PendingSteer(ticket)] = effects.as_slice() else {
                panic!("missing withdrawal ticket")
            };
            let ticket = *ticket;
            // No generic, stale or synthesized effect can withdraw.
            host.execute_effect(effects[0].clone()).await;
            assert!(host.state.pending_steer_view().is_some());
            let mut key = ctrl('u');
            match case {
                "cancelled" => host.runner.cancel(),
                "job" => host.active_job = Some(host.job_seq + 1),
                "session" => host.state.session_id = Some(Uuid::new_v4()),
                "directory" => host.state.workspace_root = fixture.workspace.join("moved"),
                "model" => host.state.model_id = "different".into(),
                "owner" => host
                    .runtime
                    .repository
                    .set_session_archived(id, true)
                    .unwrap(),
                "policy" => fixture.write_global_config("[permissions]\nread = 'deny'\n"),
                "busy" => host.state.busy = false,
                "epoch" => host.state.transcript_epoch += 1,
                "revision" => host.state.followups.pause(),
                "permission" => host.state.present_permission(PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: id,
                    action: PermissionAction::Read,
                    target: "pending".into(),
                    description: None,
                }),
                "escape" => press(&mut host, plain(KeyCode::Esc)).await,
                "paste" => {
                    host.handle_terminal_event(Event::Paste("ctrl+u".into()))
                        .await;
                }
                "resize" => {
                    host.handle_terminal_event(Event::Resize(60, 14)).await;
                }
                "duplicate" => {
                    host.pending_steer_from_key(key, Uuid::new_v4());
                }
                "key" => key = ctrl('q'),
                _ => unreachable!(),
            }
            host.pending_steer_from_key(key, ticket);
            host.pending_steer_from_key(ctrl('u'), ticket);
            assert_eq!(
                host.state.followups.pending(id).next().unwrap().receipt,
                receipt,
                "{case}"
            );
            assert!(
                host.state.composer.is_empty() && waiting(&host).is_empty(),
                "{case}"
            );
            assert!(!host.state.transcript.iter().any(|entry|matches!(entry,TranscriptEntry::Notice{text,..} if text.contains("Could not withdraw."))),"{case}");
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn a_claimed_receipt_awaits_the_original_delivery_check() {
        let (_fixture, mut host, endpoint, release) = held_turn().await;
        direct(&mut host, "already in flight").await;
        open(&mut host).await;
        release.send(()).unwrap();
        // The runner owns this message now, but the terminal has not yet
        // processed either the injection event or the matching job result.
        let result = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, Background::Turn { .. }));
        assert_eq!(host.runner.pending_steers(), 0);
        press(&mut host, ctrl('u')).await;
        assert!(host.state.composer.is_empty() && waiting(&host).is_empty());
        assert!(host.state.followups.has_direct(host.session_id));
        assert!(display(&mut host, 110, 26).contains("Could not withdraw"));
        host.handle_background(result).await;
        host.drain_events();
        assert!(!host.state.followups.has_direct(host.session_id));
        assert!(host.state.steer_hint().is_none());
        let requests = endpoint.turn_requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].matches("already in flight").count(), 1);
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn external_context_sensitive_values_and_full_queues_do_not_become_plain_rows() {
        let (_fixture, mut host, endpoint, release) = held_turn().await;
        host.state.composer.set_external_prompt("external text");
        press(&mut host, ctrl('s')).await;
        assert!(open(&mut host).await.contains("Move unavailable"));
        press(&mut host, ctrl('q')).await;
        assert_eq!(host.runner.pending_steers(), 1);
        assert!(waiting(&host).is_empty());
        press(&mut host, ctrl('u')).await;
        assert_eq!(host.state.composer.text(), "external text");
        host.state.composer.clear();
        for _ in 0..5 {
            queue_text(&mut host, "waiting").await;
        }
        direct(&mut host, "pending outside queue").await;
        assert!(open(&mut host).await.contains("Move unavailable"));
        press(&mut host, plain(KeyCode::F(8))).await;
        assert_eq!(host.runner.pending_steers(), 1);
        assert_eq!(waiting(&host), ["waiting"; 5]);
        host.secret_store
            .set(
                &host.runtime.workspace_root,
                "QUEUE_TEST",
                "pending outside queue",
                EnvSecretScope::Project,
            )
            .unwrap();
        press(&mut host, ctrl('u')).await;
        assert_eq!(host.runner.pending_steers(), 1);
        assert!(host.state.composer.is_empty());
        press(&mut host, ctrl('s')).await;
        assert!(host.state.overlay.is_none());
        assert!(!display(&mut host, 100, 20).contains("pending outside queue"));
        host.runner.cancel();
        drop(release);
        next_turn(&mut host).await;
        assert_eq!(endpoint.turn_requests().len(), 1);
        assert_eq!(waiting(&host), ["waiting"; 5]);
        endpoint.shutdown();
    }
}

#[test]
fn busy_steer_enter_requires_the_active_regular_turn_in_this_chat() {
    let mut state = AppState::new(".");
    let owner = Uuid::new_v4();
    state.followups.begin(owner, 10, false);
    assert!(state.followups.active_steer_job(owner).is_none());
    state.followups.enable_steering();
    assert_eq!(state.followups.active_steer_job(owner), Some(10));
    assert!(state.followups.active_steer_job(Uuid::new_v4()).is_none());
    state.followups.pause();
    assert!(state.followups.active_steer_job(owner).is_none());
    assert_eq!(state.followups.steer_job(owner), Some(10));
    state.followups.begin(owner, 11, false);
    assert!(state.followups.active_steer_job(owner).is_none());
}

#[tokio::test]
async fn busy_enter_guidance_does_not_follow_a_tab_or_survive_clear() {
    let (_fixture, mut host, endpoint, release) = pending_steers::held_turn().await;
    let first = host.session_id;
    host_type(&mut host, "keep the draft").await;
    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    assert!(display(&mut host, 96, 20).contains("Draft kept"));
    let second = super::live_turns::new_tab(&mut host).await;
    assert!(!display(&mut host, 96, 20).contains("Draft kept"));
    workspace_shortcut(&mut host, '1').await;
    assert_eq!(host.session_id, first);
    assert_eq!(host.state.composer.text(), "keep the draft");
    assert!(!display(&mut host, 96, 20).contains("Draft kept"));
    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    assert!(display(&mut host, 96, 20).contains("Draft kept"));
    host.state.composer.clear();
    host_type(&mut host, "/clear").await;
    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    assert!(!display(&mut host, 96, 20).contains("Draft kept"));
    assert_ne!(host.session_id, second);
    if let Some(held) = host.live_tabs.get(&first) {
        held.runner.cancel();
        super::live_turns::wait_for_tab(&mut host, first, false).await;
    } else if host.active_job.is_some() {
        host.runner.cancel();
        next_turn(&mut host).await;
    }
    drop(release);
    assert_eq!(endpoint.turn_requests().len(), 1);
    endpoint.shutdown();
}

mod pointer {
    use super::*;
    use crossterm::event::{
        MouseButton::{Left, Right},
        MouseEvent,
        MouseEventKind::{self, Down, Drag, Up},
    };
    use ratatui::{backend::TestBackend, buffer::Buffer, Terminal};

    type Point = (u16, u16);

    fn paint(host: &mut Host, w: u16, h: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        let frame = terminal
            .draw(|frame| render::draw_interactive(frame, &mut host.state))
            .unwrap();
        host.paint_queue_labels(frame.area.as_size());
        terminal.backend().buffer().clone()
    }
    fn point(host: &mut Host, row: usize, text: &str) -> Point {
        let screen = paint(host, 116, 27);
        let rect = host.queue_pointer.as_ref().expect("painted queue").labels[row].unwrap();
        assert_eq!(rect.height, 1);
        let label = (rect.x..rect.right())
            .map(|x| {
                let cell = &screen[(x, rect.y)];
                assert!(cell.modifier.contains(ratatui::style::Modifier::UNDERLINED));
                cell.symbol()
            })
            .collect::<String>();
        assert_eq!(label, text);
        (rect.x, rect.y)
    }
    async fn mouse(
        host: &mut Host,
        kind: MouseEventKind,
        (column, row): Point,
        modifiers: KeyModifiers,
    ) {
        host.handle_terminal_event(Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers,
        }))
        .await;
    }
    async fn left(host: &mut Host, kind: MouseEventKind, point: Point) {
        mouse(host, kind, point, KeyModifiers::NONE).await;
    }

    fn queued_cell(host: &mut Host, needle: &str) -> Point {
        let screen = paint(host, 110, 26);
        (0..26)
            .find_map(|y| {
                let row = (0..110)
                    .map(|x| screen[(x, y)].symbol())
                    .collect::<String>();
                let (before, _) = row.split_once(needle)?;
                Some((before.chars().count() as u16, y))
            })
            .unwrap_or_else(|| panic!("missing {needle} on queue screen"))
    }

    #[tokio::test]
    async fn queued_pointer_highlights_a_filtered_row_and_awaits_a_fresh_key() {
        for mini in [false, true] {
            let fixture = TuiFixture::new("http://127.0.0.1:1");
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini.then_some(20);
            host.state.view.mouse_capture = true;
            prepare_steer_job(&mut host);
            for prompt in ["core first", "excluded", "core last"] {
                queue_text(&mut host, prompt).await;
            }
            workspace_shortcut(&mut host, 'q').await;
            host.handle_terminal_event(Event::Paste("core".into()))
                .await;
            queued_cell(&mut host, "Click to highlight · Wheel to scroll");
            let cell = queued_cell(&mut host, "3  core last");
            assert!(host
                .queue_pointer
                .as_ref()
                .is_some_and(|p| p.list.is_some() && p.owned(&host)));
            left(&mut host, Down(Left), cell).await;
            assert!(
                matches!(&host.state.overlay,Overlay::Queue(menu) if menu.selection()==Some(0) && menu.matches==[0,2])
            );
            assert_eq!(cell, queued_cell(&mut host, "3  core last"));
            left(&mut host, Up(Left), cell).await;
            assert!(
                matches!(&host.state.overlay,Overlay::Queue(menu) if menu.selection()==Some(2) && menu.click_wait)
            );
            assert!(host.awaiting_confirmation_frame());
            for (code, mods) in [
                (KeyCode::Enter, KeyModifiers::NONE),
                (KeyCode::Delete, KeyModifiers::NONE),
                (KeyCode::Char('s'), KeyModifiers::CONTROL),
                (KeyCode::Char('u'), KeyModifiers::CONTROL),
            ] {
                physical_key(&mut host, code, mods).await;
            }
            assert_eq!(waiting(&host), ["core first", "excluded", "core last"]);
            assert!(host.state.composer.is_empty());
            assert_eq!(host.runner.pending_steers(), 0);
            queued_cell(&mut host, "› 3  core last");
            // Even a second mouse click may only highlight the row.
            left(&mut host, Down(Left), cell).await;
            left(&mut host, Up(Left), cell).await;
            assert!(host.awaiting_confirmation_frame());
            assert!(host.state.composer.is_empty());
            queued_cell(&mut host, "› 3  core last");
            physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            assert_eq!(host.state.composer.text(), "core last");
            assert_eq!(waiting(&host), ["core first", "excluded"]);
            assert!(!host.state.followups.running(host.session_id));
        }
    }

    #[tokio::test]
    async fn queued_pointer_preview_scroll_is_separate_from_list_navigation() {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = true;
        prepare_steer_job(&mut host);
        let long = (1..=32)
            .map(|n| format!("LINE_{n:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        queue_text(&mut host, &long).await;
        queue_text(&mut host, "next").await;
        workspace_shortcut(&mut host, 'q').await;
        let preview = queued_cell(&mut host, "Prompt 1 · 1–");
        let point = (preview.0, preview.1 + 1);
        left(&mut host, MouseEventKind::ScrollDown, point).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Queue(menu) if menu.selection()==Some(0) && menu.offset==1 && menu.click_wait)
        );
        queued_cell(&mut host, "Prompt 1 · 2–");
        left(&mut host, MouseEventKind::ScrollUp, point).await;
        queued_cell(&mut host, "Prompt 1 · 1–");
        left(&mut host, MouseEventKind::ScrollDown, (0, 0)).await;
        let first = queued_cell(&mut host, "› 1  LINE_01");
        left(&mut host, MouseEventKind::ScrollDown, first).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Queue(menu) if menu.selection()==Some(1) && menu.offset==0 && menu.click_wait)
        );
        let next = queued_cell(&mut host, "› 2  next");
        left(&mut host, MouseEventKind::ScrollUp, next).await;
        queued_cell(&mut host, "› 1  LINE_01");
        physical_key(&mut host, KeyCode::Delete, KeyModifiers::NONE).await;
        paint(&mut host, 110, 26);
        assert!(host.queue_pointer.is_none());
        left(&mut host, MouseEventKind::ScrollDown, next).await;
        left(&mut host, Down(Left), next).await;
        left(&mut host, Up(Left), next).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Queue(menu) if menu.deleting && menu.confirmation_visible && menu.selection()==Some(0))
        );
        assert!(host.state.composer.is_empty());
        assert_eq!(waiting(&host), [long.as_str(), "next"]);
    }

    #[tokio::test]
    async fn queued_pointer_drops_intervening_events_stale_rows_and_changed_owners() {
        for case in [
            "drag", "held", "moved", "modifier", "outside", "button", "focus", "resize", "reflow",
            "narrow", "mini", "off", "owner", "session", "epoch", "job", "archive", "agent",
            "filter", "reject", "reopened", "revision", "draft",
        ] {
            let fixture = TuiFixture::new("http://127.0.0.1:1");
            let mut host = test_host(&fixture).await;
            host.state.view.mouse_capture = true;
            let session = host.session_id;
            prepare_steer_job(&mut host);
            queue_text(&mut host, "first").await;
            queue_text(&mut host, "second").await;
            workspace_shortcut(&mut host, 'q').await;
            let cell = queued_cell(&mut host, "2  second");
            left(&mut host, Down(Left), cell).await;
            assert!(
                host.queue_pointer
                    .as_ref()
                    .is_some_and(|p| p.pressed == Some(cell)),
                "{case}"
            );
            let mut end = cell;
            let mut mods = KeyModifiers::NONE;
            let mut button = Left;
            match case {
                "drag" => left(&mut host, Drag(Left), cell).await,
                "held" => left(&mut host, Down(Left), cell).await,
                "moved" => left(&mut host, MouseEventKind::Moved, cell).await,
                "modifier" => mods = KeyModifiers::SHIFT,
                "outside" => end.0 += 1,
                "button" => button = Right,
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                    paint(&mut host, 110, 26);
                    assert!(host.queue_pointer.is_none());
                    host.handle_terminal_event(Event::FocusGained).await;
                    paint(&mut host, 110, 26);
                }
                "resize" => {
                    host.handle_terminal_event(Event::Resize(110, 26)).await;
                    paint(&mut host, 110, 26);
                }
                "reflow" => {
                    paint(&mut host, 112, 26);
                }
                "narrow" => {
                    paint(&mut host, 28, 18);
                    assert!(host.queue_pointer.is_none());
                }
                "mini" => host.state.mini_replay = Some(20),
                "off" => host.state.view.mouse_capture = false,
                "owner" => host.checkout_owner = Arc::new(()),
                "session" => host.state.session_id = Some(Uuid::new_v4()),
                "epoch" => host.state.transcript_epoch += 1,
                "job" => host.job_seq += 1,
                "archive" => {
                    host.runtime
                        .repository
                        .set_session_archived(session, true)
                        .unwrap();
                }
                "agent" => {
                    host.runtime
                        .repository
                        .set_session_agent(session, Some("changed"))
                        .unwrap();
                }
                "filter" => {
                    host.state.handle_paste("first");
                }
                "reject" => {
                    host.handle_terminal_event(Event::Paste("malformed\nquery".into()))
                        .await;
                    paint(&mut host, 110, 26);
                    assert!(host.queue_pointer.is_none());
                }
                "reopened" => {
                    host_key_plain(&mut host, KeyCode::Esc).await;
                    workspace_shortcut(&mut host, 'q').await;
                    paint(&mut host, 110, 26);
                }
                "revision" => {
                    let prior = host.state.followups.revision();
                    host.state.followups.pause();
                    assert_ne!(host.state.followups.revision(), prior);
                }
                "draft" => {
                    let prior = host.state.followups.revision();
                    host.state.composer.set_text("changed");
                    host.state.queue_draft(session, host.job_seq);
                    // The picker keeps this paused. Even a change to the
                    // draft alone must interrupt an unfinished click.
                    assert_eq!(host.state.followups.revision(), prior);
                    assert_eq!(host.state.composer.text(), "changed");
                }
                _ => unreachable!(),
            }
            mouse(&mut host, Up(button), end, mods).await;
            assert!(
                !matches!(&host.state.overlay,Overlay::Queue(menu) if menu.selection()==Some(1) || menu.review.is_some() || menu.deleting),
                "{case}"
            );
            assert_eq!(host.runner.pending_steers(), 0, "{case}");
            assert_ne!(host.state.composer.text(), "second", "{case}");
            assert!(
                host.state
                    .followups
                    .list(session)
                    .is_some_and(|rows| rows.get(1).is_some_and(|s| s == "second")),
                "{case}"
            );
        }
    }

    #[tokio::test]
    async fn queued_pointer_wheel_never_changes_the_prompt_under_a_steer_review() {
        for mini in [false, true] {
            let fixture = TuiFixture::new("http://127.0.0.1:1");
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini.then_some(20);
            host.state.view.mouse_capture = true;
            prepare_steer_job(&mut host);
            queue_text(&mut host, "first reviewed").await;
            queue_text(&mut host, "second untouched").await;
            workspace_shortcut(&mut host, 'q').await;
            review_steer(&mut host).await;
            assert!(host.state.displayed_queue_steer().is_some());
            left(&mut host, MouseEventKind::ScrollDown, (48, 12)).await;
            assert!(host.state.displayed_queue_steer().is_some());
            assert!(
                matches!(&host.state.overlay,Overlay::Queue(menu) if menu.selection()==Some(0) && menu.review.is_some())
            );
            let screen = display(&mut host, 100, 26);
            assert!(screen.contains("first reviewed") && !screen.contains("second untouched"));
            assert_eq!(waiting(&host), ["first reviewed", "second untouched"]);
            assert_eq!(host.runner.pending_steers(), 0);
            assert!(host.state.composer.is_empty());
        }
    }

    #[tokio::test]
    async fn clicked_pending_steer_reviews_only_the_last_receipt_and_keeps_its_queue_slot() {
        let (_fixture, mut host, endpoint, release) = pending_steers::held_turn().await;
        pending_steers::direct(&mut host, "direct private").await;
        for text in ["first", "reviewed second", "last"] {
            queue_text(&mut host, text).await;
        }
        workspace_shortcut(&mut host, 'q').await;
        host_key_plain(&mut host, KeyCode::Down).await;
        review_steer(&mut host).await;
        ctrl_key(&mut host, 'y').await;
        assert_eq!(host.runner.pending_steers(), 2);
        let p = point(&mut host, 2, "Last pending steer (2)");
        assert_eq!(&host.state.queue_labels[..2], &[None, None]);
        left(&mut host, Down(Left), p).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(point(&mut host, 2, "Last pending steer (2)"), p);
        left(&mut host, Up(Left), p).await;
        assert!(host.awaiting_confirmation_frame());
        host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE)))
            .await;
        assert_eq!(host.runner.pending_steers(), 2);
        let screen = display(&mut host, 80, 18);
        assert!(
            screen.contains("Pending steer 2 of 2")
                && screen.contains("reviewed second")
                && !screen.contains("direct private"),
            "{screen}"
        );
        host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE)))
            .await;
        assert_eq!(host.runner.pending_steers(), 1);
        assert_eq!(waiting(&host), ["first", "reviewed second", "last"]);
        assert!(!host.state.followups.running(host.session_id));
        release.send(()).unwrap();
        next_turn(&mut host).await;
        host.drain_events();
        let requests = endpoint.turn_requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].matches("direct private").count(), 1);
        assert!(requests
            .iter()
            .all(|body| !body.contains("reviewed second")));
        assert_eq!(waiting(&host), ["first", "reviewed second", "last"]);
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn browsing_waiting_prompts_during_steering_preserves_the_exact_pending_slot() {
        let (_fixture, mut host, endpoint, release) = pending_steers::held_turn().await;
        let original = ["first waiting", "selected private", "last waiting"];
        for text in original {
            queue_text(&mut host, text).await;
        }
        workspace_shortcut(&mut host, 'q').await;
        host_key_plain(&mut host, KeyCode::Down).await;
        review_steer(&mut host).await;
        ctrl_key(&mut host, 'y').await;
        let id = host.session_id;
        let revision = host.state.followups.revision();
        let slot = host.state.followups.reserved_row(id).unwrap();
        assert_eq!(slot.0, 1);
        let screen = display(&mut host, 116, 27);
        assert!(
            screen.contains("2 paused") && !screen.contains("selected private"),
            "{screen}"
        );
        host.state.keymap = serde_json::from_str(r#"{"session.undo":"<leader>u"}"#).unwrap();
        workspace_shortcut(&mut host, 'u').await;
        assert!(host.state.browsing_waiting() && host.state.awaiting_queue_frame());
        let latest = display(&mut host, 116, 27);
        assert!(
            latest.contains("› 2  last waiting") && !latest.contains("selected private"),
            "{latest}"
        );
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.followups.revision(), revision);
        assert_eq!(host.state.followups.reserved_row(id), Some(slot));
        assert_eq!(waiting(&host), original);
        host_key_plain(&mut host, KeyCode::Esc).await;
        let p = point(&mut host, 3, "2 paused");
        left(&mut host, Down(Left), p).await;
        left(&mut host, Up(Left), p).await;
        assert!(host.state.browsing_waiting() && host.state.awaiting_queue_frame());
        host_key_plain(&mut host, KeyCode::Enter).await;
        let screen = display(&mut host, 116, 27);
        for text in [
            "2 paused",
            "› 1  first waiting",
            "2  last waiting",
            "Read only while steering",
        ] {
            assert!(screen.contains(text), "{text} in {screen}");
        }
        for text in [
            "selected private",
            "remove",
            "Restore",
            "Review steer",
            "Append",
            "Shift+",
        ] {
            assert!(!screen.contains(text), "{text} in {screen}");
        }
        let last = queued_cell(&mut host, "2  last waiting");
        left(&mut host, Down(Left), last).await;
        left(&mut host, Up(Left), last).await;
        queued_cell(&mut host, "› 2  last waiting");
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert_eq!(host.state.followups.reserved_row(id), Some(slot));
        assert_eq!(waiting(&host), original);
        assert!(host.state.composer.is_empty());
        host_key_plain(&mut host, KeyCode::Up).await;
        host_key_plain(&mut host, KeyCode::Down).await;
        assert!(display(&mut host, 116, 27).contains("› 2  last waiting"));
        for (key, modifiers) in [
            (KeyCode::Enter, KeyModifiers::NONE),
            (KeyCode::Delete, KeyModifiers::NONE),
            (KeyCode::Delete, KeyModifiers::NONE),
            (KeyCode::Up, KeyModifiers::SHIFT),
            (KeyCode::Char('s'), KeyModifiers::CONTROL),
            (KeyCode::Char('u'), KeyModifiers::CONTROL),
            (KeyCode::Char('d'), KeyModifiers::CONTROL),
        ] {
            host.handle_terminal_event(Event::Key(KeyEvent::new(key, modifiers)))
                .await;
            assert!(display(&mut host, 116, 27).contains("› 2  last waiting"));
            assert_eq!(waiting(&host), original);
            assert_eq!(host.state.followups.reserved_row(id), Some(slot));
            assert_eq!(host.state.followups.revision(), revision);
            assert!(host.state.composer.is_empty());
        }
        host.handle_terminal_event(Event::Paste("first".into()))
            .await;
        let filtered = display(&mut host, 116, 27);
        assert!(filtered.contains("first waiting") && !filtered.contains("last waiting"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none());
        workspace_shortcut(&mut host, 'q').await;
        assert!(display(&mut host, 116, 27).contains("Read only while steering"));
        release.send(()).unwrap();
        next_turn(&mut host).await;
        host.drain_events();
        assert!(host.state.overlay.is_none());
        assert_eq!(waiting(&host), ["first waiting", "last waiting"]);
        assert!(!host.state.followups.running(id));
        let requests = endpoint.turn_requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].matches("selected private").count(), 1);
        assert!(!requests[1].contains("first waiting") && !requests[1].contains("last waiting"));
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn pending_label_never_retargets_after_motion_resize_draft_or_delivery() {
        let (_fixture, mut host, endpoint, release) = pending_steers::held_turn().await;
        pending_steers::direct(&mut host, "secret one").await;
        assert!(!display(&mut host, 80, 18).contains("secret one"));
        for change in 0..4 {
            let p = point(&mut host, 2, "Pending steer");
            left(&mut host, Down(Left), p).await;
            match change {
                0 => left(&mut host, MouseEventKind::Moved, p).await,
                1 => {
                    paint(&mut host, 115, 27);
                }
                2 => host.state.composer.set_text("new draft"),
                _ => host.state.view.mouse_capture = false,
            }
            left(&mut host, Up(Left), p).await;
            assert!(host.state.overlay.is_none());
            assert_eq!(host.runner.pending_steers(), 1);
            if change == 2 {
                assert_eq!(host.state.composer.text(), "new draft");
                host.state.composer.set_text("");
            }
            host.state.view.mouse_capture = true;
        }
        let p = point(&mut host, 2, "Pending steer");
        left(&mut host, Down(Left), p).await;
        release.send(()).unwrap();
        next_turn(&mut host).await;
        host.drain_events();
        left(&mut host, Up(Left), p).await;
        assert!(host.state.overlay.is_none());
        assert!(host.state.steer_label().is_none());
        assert_eq!(endpoint.turn_requests().len(), 2);
        assert!(host.state.queued().is_none());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn clicked_queue_opens_exact_paused_row_and_waits_for_its_own_frame() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        prepare_queue_job(&mut host);
        for text in ["private first", "private second"] {
            queue_text(&mut host, text).await;
        }
        host.state.composer.set_text("unsent");
        host.state.composer.move_left();
        let p = point(&mut host, 1, "2");
        left(&mut host, Down(Left), p).await;
        assert!(host.state.overlay.is_none() && host.state.followups.running(host.session_id));
        assert_eq!(point(&mut host, 1, "2"), p);
        left(&mut host, Up(Left), p).await;
        assert!(
            matches!(&host.state.overlay, Overlay::Queue(menu) if menu.click_wait && menu.selection()==Some(1))
        );
        assert!(!host.state.followups.running(host.session_id));
        assert!(host.state.awaiting_queue_frame());
        assert!(display(&mut host, 32, 8).contains("Enlarge to review"));
        for key in [KeyCode::Delete, KeyCode::Up, KeyCode::Enter] {
            host_key_plain(&mut host, key).await;
        }
        host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
        host.handle_terminal_event(Event::Paste("first".into()))
            .await;
        assert!(
            matches!(&host.state.overlay, Overlay::Queue(menu) if menu.click_wait && menu.selection()==Some(1)
            && menu.query.is_empty() && menu.review.is_none() && !menu.deleting && menu.warning.is_none())
        );
        let screen = display(&mut host, 116, 27);
        assert!(screen.contains("› 2  private second"));
        assert!(matches!(&host.state.overlay, Overlay::Queue(menu) if !menu.click_wait));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "unsent");
        assert_eq!(host.state.composer.cursor(), 5);
        complete(&mut host).await;
        assert!(host.active_job.is_none());
        host.state.composer.clear();
        let p = point(&mut host, 0, "2 paused");
        left(&mut host, Down(Left), p).await;
        left(&mut host, Up(Left), p).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(
            matches!(&host.state.overlay, Overlay::Queue(menu) if menu.click_wait && menu.selection()==Some(0))
        );
        assert_eq!(waiting(&host), ["private first", "private second"]);
        assert!(host.state.composer.text().is_empty());
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none());
        workspace_shortcut(&mut host, 'q').await;
        assert!(
            matches!(&host.state.overlay,Overlay::Queue(menu) if menu.selection()==Some(0) && !menu.click_wait)
        );
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "private first");
        assert_eq!(waiting(&host), ["private second"]);
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    const FRONT_STEER: &str = "Enter steers queued line 1";
    const FRONT_PROFILE: &str = r#"{"prompt.steer.queued":"enter"}"#;

    #[tokio::test]
    async fn queued_enter_delivers_only_the_reviewed_first_row_and_keeps_later_prompts_paused() {
        for mouse in [true, false] {
            let (fixture, mut host, endpoint, release) = pending_steers::held_turn().await;
            let session = host.session_id;
            host.state.view.mouse_capture = mouse;
            host.state.mini_replay = (!mouse).then_some(8);
            std::fs::write(fixture.paths.data_dir.join("tui-keys.json"), FRONT_PROFILE).unwrap();
            host.state.keymap = serde_json::from_str(FRONT_PROFILE).unwrap();
            physical_line(&mut host, "First λ").await;
            physical_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
            physical_line(&mut host, "Keep second").await;
            physical_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
            assert_eq!(waiting(&host), ["First λ", "Keep second"]);
            let screen = busy_screen(&mut host, 116);
            assert!(
                screen.contains(FRONT_STEER) && screen.contains("First λ"),
                "{screen}"
            );
            physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            assert_eq!(host.runner.pending_steers(), 1);
            assert_eq!(waiting(&host), ["First λ", "Keep second"]);
            assert!(host.state.followups.delivery_pending(session));
            assert!(!host.state.followups.running(session));
            assert!(!busy_screen(&mut host, 116).contains(FRONT_STEER));
            physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            assert_eq!(host.runner.pending_steers(), 1);
            release.send(()).unwrap();
            next_turn(&mut host).await;
            assert_eq!(waiting(&host), ["Keep second"]);
            let requests = endpoint.turn_requests();
            assert_eq!(requests.len(), 2);
            assert!(!requests[0].contains("First λ"));
            assert_eq!(requests[1].matches("First λ").count(), 1);
            assert!(!requests[1].contains("Keep second"));
            endpoint.shutdown();
        }
    }

    #[tokio::test]
    async fn queued_enter_needs_a_private_complete_frame_current_route_and_unmodified_physical_key()
    {
        let (fixture, mut host, endpoint, release) = pending_steers::held_turn().await;
        let session = host.session_id;
        let path = fixture.paths.data_dir.join("tui-keys.json");
        std::fs::write(&path, FRONT_PROFILE).unwrap();
        host.state.keymap = serde_json::from_str(FRONT_PROFILE).unwrap();
        physical_line(&mut host, "A queued line that will be clipped").await;
        physical_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
        let enter = KeyEvent::from(KeyCode::Enter);
        let owner = host.checkout_owner.clone();
        let repo = host.runtime.repository.clone();
        // Typeahead with no fresh frame has no authority.
        host.handle_terminal_event(Event::Key(enter)).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.runner.pending_steers(), 0);
        for case in [
            "repeat",
            "release",
            "owner",
            "job",
            "archive",
            "reassigned",
            "editor",
            "resize",
            "disabled",
            "file",
            "epoch",
            "picker",
            "clipboard",
            "worker",
            "selected",
            "synthetic",
        ] {
            let screen = busy_screen(&mut host, 116);
            assert!(screen.contains(FRONT_STEER), "{case}: {screen}");
            let mut key = enter;
            match case {
                "repeat" => key.kind = KeyEventKind::Repeat,
                "release" => key.kind = KeyEventKind::Release,
                "owner" => host.checkout_owner = Arc::new(()),
                "job" => host.job_seq += 1,
                "archive" => repo.set_session_archived(session, true).unwrap(),
                "reassigned" => {
                    repo.set_session_agent(session, Some("elsewhere")).unwrap();
                }
                "editor" => {
                    host.state.composer.set_text("other");
                    host.state.composer.clear();
                }
                "resize" => {
                    host.handle_terminal_event(Event::Resize(100, 24)).await;
                }
                "disabled" => host.state.keymap = serde_json::from_str(STEER_PROFILE).unwrap(),
                "file" => std::fs::write(&path, STEER_PROFILE).unwrap(),
                "epoch" => host.state.transcript_epoch += 1,
                "picker" => host.state.picker_barrier = true,
                "clipboard" => host.state.clipboard_barrier = true,
                "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
                "selected" => host.state.selected_tool = Some(0),
                _ => {}
            }
            if case == "synthetic" {
                assert!(host.state.handle_key(key, Instant::now()).is_empty());
            } else {
                host.handle_terminal_event(Event::Key(key)).await;
            }
            assert!(host.state.overlay.is_none(), "{case}");
            assert_eq!(host.runner.pending_steers(), 0, "{case}");
            assert_eq!(waiting(&host), ["A queued line that will be clipped"]);
            assert!(host.state.followups.running(session), "{case}");
            match case {
                "owner" => host.checkout_owner = owner.clone(),
                "job" => host.job_seq -= 1,
                "archive" => repo.set_session_archived(session, false).unwrap(),
                "reassigned" => {
                    repo.set_session_agent(session, None).unwrap();
                }
                "disabled" => host.state.keymap = serde_json::from_str(FRONT_PROFILE).unwrap(),
                "file" => std::fs::write(&path, FRONT_PROFILE).unwrap(),
                "picker" => host.state.picker_barrier = false,
                "clipboard" => host.state.clipboard_barrier = false,
                "worker" => host.state.worker_parent = None,
                "selected" => host.state.selected_tool = None,
                _ => {}
            }
        }
        let clipped = busy_screen(&mut host, 44);
        assert!(
            !clipped.contains(FRONT_STEER) && clipped.contains("Enter pauses and reviews queue"),
            "{clipped}"
        );
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(matches!(host.state.overlay, Overlay::Queue(_)));
        assert_eq!(host.runner.pending_steers(), 0);
        host.runner.cancel();
        drop(release);
        next_turn(&mut host).await;
        assert_eq!(endpoint.turn_requests().len(), 1);
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn queued_enter_cannot_arm_paste_reordered_rows_or_a_different_job() {
        let (fixture, mut host, endpoint, release) = pending_steers::held_turn().await;
        let session = host.session_id;
        std::fs::write(fixture.paths.data_dir.join("tui-keys.json"), FRONT_PROFILE).unwrap();
        host.state.keymap = serde_json::from_str(FRONT_PROFILE).unwrap();
        for text in [
            "Pasted line",
            "Restricted @mention",
            "With trailing space ",
            "password=private-value",
        ] {
            if text == "Pasted line" {
                host.handle_terminal_event(Event::Paste(text.to_owned()))
                    .await;
            } else {
                physical_line(&mut host, text).await;
            }
            if text == "Restricted @mention" {
                assert!(matches!(host.state.overlay, Overlay::Files { .. }));
                physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
                assert!(host.state.overlay.is_none());
                assert!(host.state.picker_barrier);
                physical_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
                assert!(waiting(&host).is_empty());
                assert_eq!(host.state.composer.text(), text);
                assert!(busy_screen(&mut host, 116).contains(text));
                assert!(!host.state.picker_barrier);
            }
            assert_eq!(host.state.composer.text(), text);
            physical_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
            assert_eq!(waiting(&host), [text]);
            assert!(!busy_screen(&mut host, 116).contains(FRONT_STEER));
            assert_eq!(
                host.state.followups.remove(session, 0).as_deref(),
                Some(text)
            );
        }
        for _ in 0..2 {
            physical_line(&mut host, "Same input").await;
            physical_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
        }
        assert!(busy_screen(&mut host, 116).contains(FRONT_STEER));
        assert_eq!(host.state.followups.move_prompt(session, 1, true), Some(0));
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert_eq!(host.runner.pending_steers(), 0);
        assert!(!busy_screen(&mut host, 116).contains(FRONT_STEER));
        host.state.followups.begin(session, host.job_seq + 1, true);
        host.state.followups.enable_steering();
        assert!(host.state.followups.enter_front(session).is_none());
        assert_eq!(waiting(&host), ["Same input", "Same input"]);
        host.runner.cancel();
        drop(release);
        next_turn(&mut host).await;
        assert_eq!(endpoint.turn_requests().len(), 1);
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn queued_enter_after_a_direct_instruction_rechecks_the_pending_identity_and_preserves_both_on_cancel(
    ) {
        for case in [
            "direct",
            "changed",
            "different turn",
            "replaced owner",
            "cancel",
        ] {
            let (fixture, mut host, endpoint, release) = pending_steers::held_turn().await;
            let id = host.session_id;
            std::fs::write(fixture.paths.data_dir.join("tui-keys.json"), FRONT_PROFILE).unwrap();
            host.state.keymap = serde_json::from_str(FRONT_PROFILE).unwrap();
            if matches!(case, "different turn" | "replaced owner") {
                let (mut owner, directory) = host.steer_owner(id).unwrap();
                if case == "replaced owner" {
                    owner.created_at += 1;
                }
                let job = if case == "different turn" {
                    host.job_seq + 1
                } else {
                    host.job_seq
                };
                host.state.composer.set_text("Older");
                let draft = host.state.composer.take_accepted_steer("Older".into());
                host.state
                    .followups
                    .track_direct(owner, directory, job, Uuid::new_v4(), draft);
            } else {
                pending_steers::direct(&mut host, "Earlier instruction").await;
            }
            physical_line(&mut host, "New line").await;
            physical_key(&mut host, KeyCode::Char('q'), KeyModifiers::CONTROL).await;
            let screen = busy_screen(&mut host, 116);
            assert!(
                screen.contains("Pending steer") && screen.contains("New line"),
                "{case}: {screen}"
            );
            assert!(!screen.contains("Earlier instruction"));
            if case == "different turn" {
                assert!(!screen.contains(FRONT_STEER), "{screen}");
            }
            if case == "changed" {
                // A new receipt retires the earlier frame even though the
                // front prompt and editor projection have not changed.
                let (owner, directory) = host.steer_owner(id).unwrap();
                let mut other = crate::tui::state::Composer::default();
                other.set_text("Changed");
                host.state.followups.track_direct(
                    owner,
                    directory,
                    host.job_seq,
                    Uuid::new_v4(),
                    other.take_accepted_steer("Changed".into()),
                );
            }
            physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            let accepted = matches!(case, "direct" | "cancel");
            assert_eq!(
                host.state.followups.delivery_pending(id),
                accepted,
                "{case}"
            );
            assert_eq!(waiting(&host), ["New line"], "{case}");
            assert_eq!(
                host.runner.pending_steers(),
                match case {
                    "changed" => 1,
                    "direct" | "cancel" => 2,
                    _ => 0,
                },
                "{case}"
            );
            if case == "direct" {
                release.send(()).unwrap();
                next_turn(&mut host).await;
                assert!(waiting(&host).is_empty() && !host.state.followups.has_direct(id));
                let requests = endpoint.turn_requests();
                assert_eq!(requests.len(), 2);
                let body = &requests[1];
                assert_eq!(body.matches("Earlier instruction").count(), 1);
                assert_eq!(body.matches("New line").count(), 1);
                assert!(body.find("Earlier instruction").unwrap() < body.find("New line").unwrap());
            } else {
                host.runner.cancel();
                drop(release);
                next_turn(&mut host).await;
                assert_eq!(endpoint.turn_requests().len(), 1);
                assert_eq!(waiting(&host), ["New line"]);
                assert!(host.state.followups.has_direct(id));
                assert!(!host.state.followups.delivery_pending(id));
            }
            endpoint.shutdown();
        }
    }
    const ENTER_STEERS: &str = "Enter steers this turn";
    const STEER_PROFILE: &str = r#"{"prompt.steer.busy":"enter"}"#;

    async fn physical_line(host: &mut Host, text: &str) {
        for ch in text.chars() {
            physical_key(host, KeyCode::Char(ch), KeyModifiers::NONE).await;
        }
    }

    fn busy_screen(host: &mut Host, width: u16) -> String {
        paint(host, width, 28)
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[tokio::test]
    async fn busy_steer_enter_rejects_ineligible_and_stale_inputs_without_hidden_delivery() {
        let (fixture, mut host, endpoint, release) = pending_steers::held_turn().await;
        let session = host.session_id;
        let owner = Arc::clone(&host.checkout_owner);
        let repo = host.runtime.repository.clone();
        let profile = fixture.paths.data_dir.join("tui-keys.json");
        std::fs::write(&profile, STEER_PROFILE).unwrap();
        fixture.write_workspace_file("existing.pdf", "%PDF-1.7\nexisting\n%%EOF");
        host.state.keymap = serde_json::from_str(STEER_PROFILE).unwrap();
        let plain = KeyEvent::from(KeyCode::Enter);
        for case in [
            "prepaint",
            "repeat",
            "release",
            "nonphysical",
            "cursor",
            "selected",
            "modifier",
            "paste",
            "recalled",
            "generated",
            "assigned",
            "modified",
            "owner",
            "job",
            "settled",
            "session",
            "epoch",
            "profile",
            "archive",
            "config",
            "resize",
            "focus",
            "tiny",
            "wrapped",
            "selection",
            "picker",
            "clipboard",
            "files",
            "question",
            "permission",
            "worker",
            "untrusted",
            "secret",
            "mention",
            "trailing",
        ] {
            host.state.composer.clear();
            let line = match case {
                "secret" => "password=mycredential",
                "mention" => "Do not expand @worker here",
                "trailing" => "Trailing space ",
                _ => "Only typed text",
            };
            match case {
                "paste" => {
                    host.handle_terminal_event(Event::Paste(line.to_owned()))
                        .await;
                }
                "generated" => host_type(&mut host, line).await,
                "assigned" => host.state.composer.set_text(line),
                "recalled" => {
                    host.state.composer.record_prompt(line);
                    assert!(host.state.composer.history_prev());
                }
                _ => physical_line(&mut host, line).await,
            };
            let draft = host.state.composer.text();
            assert_eq!(draft, line, "{case}");
            if case != "prepaint" {
                let frame = busy_screen(&mut host, 116);
                let visible = !matches!(
                    case,
                    "paste"
                        | "generated"
                        | "assigned"
                        | "recalled"
                        | "secret"
                        | "mention"
                        | "trailing"
                );
                assert_eq!(frame.contains(ENTER_STEERS), visible, "{case} {frame}");
            }
            let mut event = plain;
            match case {
                "repeat" => event.kind = KeyEventKind::Repeat,
                "release" => event.kind = KeyEventKind::Release,
                "modifier" => event.modifiers = KeyModifiers::SHIFT,
                "cursor" => host.state.composer.move_left(),
                "selected" => host.state.selected_tool = Some(0),
                "selection" => host.state.composer.select_all(),
                "modified" => host.state.composer.set_text(&draft),
                "owner" => host.checkout_owner = Arc::new(()),
                "job" => host.job_seq += 1,
                "settled" => {
                    host.state.busy = false;
                    host.active_job = None;
                }
                "session" => host.state.session_id = Some(Uuid::new_v4()),
                "epoch" => host.state.transcript_epoch += 1,
                "profile" => std::fs::write(&profile, "{}").unwrap(),
                "archive" => repo.set_session_archived(session, true).unwrap(),
                "config" => host.state.keymap = Default::default(),
                "resize" => {
                    host.handle_terminal_event(Event::Resize(118, 26)).await;
                }
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                    host.handle_terminal_event(Event::FocusGained).await;
                }
                "tiny" => assert!(!busy_screen(&mut host, 18).contains(ENTER_STEERS)),
                "wrapped" => {
                    physical_line(&mut host, &"x".repeat(58)).await;
                    assert!(!busy_screen(&mut host, 54).contains(ENTER_STEERS));
                }
                "picker" => host.state.picker_barrier = true,
                "clipboard" => host.state.clipboard_barrier = true,
                "files" => {
                    host.state
                        .pending_files
                        .append(&fixture.workspace.join("existing.pdf"))
                        .unwrap();
                }
                "question" => {
                    host.state.present_question(PendingQuestion {
                        mcp: None,
                        id: Uuid::new_v4(),
                        session_id: session,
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
                    assert!(!host.state.may_steer_by_enter());
                    host.state.clear_questions();
                }
                "permission" => {
                    host.state.apply_event(&AgentEvent::PermissionRequested {
                        request: PermissionRequest {
                            id: Uuid::new_v4(),
                            session_id: session,
                            action: PermissionAction::Read,
                            target: "existing.pdf".into(),
                            description: None,
                        },
                    });
                    assert!(!host.state.may_steer_by_enter());
                    host.state.pending_permission = None;
                }
                "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
                "untrusted" => {
                    repo.set_session_agent(session, Some("different")).unwrap();
                }
                _ => {}
            }
            let draft = host.state.composer.text();
            if case == "nonphysical" {
                assert!(host.state.handle_key(event, Instant::now()).is_empty());
            } else {
                host.handle_terminal_event(Event::Key(event)).await;
            }
            assert_eq!(host.runner.pending_steers(), 0, "{case}");
            assert!(waiting(&host).is_empty(), "{case}");
            if case == "modifier" {
                assert_eq!(host.state.composer.text(), format!("{draft}\n"));
            } else {
                assert_eq!(host.state.composer.text(), draft, "{case}");
            }
            match case {
                "owner" => host.checkout_owner = Arc::clone(&owner),
                "job" => host.job_seq -= 1,
                "settled" => {
                    host.state.busy = true;
                    host.active_job = Some(host.job_seq);
                }
                "session" => host.state.session_id = Some(session),
                "selected" => host.state.selected_tool = None,
                "profile" => std::fs::write(&profile, STEER_PROFILE).unwrap(),
                "archive" => repo.set_session_archived(session, false).unwrap(),
                "config" => host.state.keymap = serde_json::from_str(STEER_PROFILE).unwrap(),
                "picker" => host.state.picker_barrier = false,
                "clipboard" => host.state.clipboard_barrier = false,
                "files" => assert!(host.state.pending_files.remove(0)),
                "worker" => host.state.worker_parent = None,
                "untrusted" => {
                    repo.set_session_agent(session, None).unwrap();
                }
                _ => {}
            }
        }
        host.state.composer.clear();
        queue_text(&mut host, "first").await;
        physical_line(&mut host, "later").await;
        assert!(!busy_screen(&mut host, 116).contains(ENTER_STEERS));
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert_eq!(waiting(&host), ["first"]);
        assert_eq!(host.runner.pending_steers(), 0);
        assert_eq!(host.state.composer.text(), "later");
        host.runner.cancel();
        drop(release);
        next_turn(&mut host).await;
        assert_eq!(endpoint.turn_requests().len(), 1);
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn busy_steer_after_grapheme_backspace_still_requires_a_fresh_visible_owner() {
        for mini in [false, true] {
            let (fixture, mut host, endpoint, release) = pending_steers::held_turn().await;
            host.state.mini_replay = mini.then_some(8);
            host.state.view.mouse_capture = !mini;
            std::fs::write(fixture.paths.data_dir.join("tui-keys.json"), STEER_PROFILE).unwrap();
            host.state.keymap = serde_json::from_str(STEER_PROFILE).unwrap();
            let original = Arc::clone(&host.checkout_owner);
            for (case, prefix, cluster) in [
                ("owner", "No delivery", "e\u{301}"),
                ("hidden", "Private line", "👩‍💻"),
                ("settled", "Still drafting", "🇨🇦"),
                ("pasted", "Untrusted line", "e\u{301}"),
                ("fresh", "Keep this edit", "👩‍💻"),
            ] {
                host.state.composer.clear();
                let typed = format!("{prefix}{cluster}");
                if case == "pasted" {
                    host.handle_terminal_event(Event::Paste(typed.clone()))
                        .await;
                } else {
                    physical_line(&mut host, &typed).await;
                }
                assert_eq!(host.state.composer.text(), typed);
                physical_key(&mut host, KeyCode::Backspace, KeyModifiers::NONE).await;
                assert_eq!(host.state.composer.text(), prefix, "{case}");
                let screen = busy_screen(&mut host, 116);
                assert_eq!(
                    screen.contains(ENTER_STEERS),
                    case != "pasted",
                    "{case} {screen}"
                );
                match case {
                    "owner" => host.checkout_owner = Arc::new(()),
                    "hidden" => assert!(!busy_screen(&mut host, 18).contains(ENTER_STEERS)),
                    "settled" => {
                        host.state.busy = false;
                        host.active_job = None;
                    }
                    _ => {}
                }
                physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
                assert!(waiting(&host).is_empty());
                if case == "fresh" {
                    assert!(host.state.composer.is_empty());
                    assert_eq!(host.runner.pending_steers(), 1);
                } else {
                    assert_eq!(host.runner.pending_steers(), 0, "{case}");
                    assert_eq!(host.state.composer.text(), prefix, "{case}");
                    host.checkout_owner = Arc::clone(&original);
                    host.state.busy = true;
                    host.active_job = Some(host.job_seq);
                }
            }
            release.send(()).unwrap();
            next_turn(&mut host).await;
            let requests = endpoint.turn_requests();
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[1].matches("Keep this edit").count(), 1);
            for hidden in [
                "No delivery",
                "Private line",
                "Still drafting",
                "Untrusted line",
                "👩‍💻",
                "🇨🇦",
            ] {
                assert!(
                    !requests.iter().any(|request| request.contains(hidden)),
                    "{hidden}"
                );
            }
            endpoint.shutdown();
        }
    }

    #[tokio::test]
    async fn busy_steer_enter_only_accepts_one_visible_line_in_the_active_turn() {
        for mouse in [true, false] {
            let (fixture, mut host, endpoint, release) = pending_steers::held_turn().await;
            host.state.view.mouse_capture = mouse;
            host.state.mini_replay = (!mouse).then_some(8);
            let path = fixture.paths.data_dir.join("tui-keys.json");
            std::fs::write(path, STEER_PROFILE).unwrap();
            host.state.keymap = serde_json::from_str(STEER_PROFILE).unwrap();
            physical_line(&mut host, "Direct λ").await;
            let text = busy_screen(&mut host, 116);
            assert!(
                text.contains(ENTER_STEERS) && text.contains("Direct λ"),
                "{text}"
            );
            physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            assert!(host.state.composer.is_empty());
            assert_eq!(host.runner.pending_steers(), 1);
            physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            assert_eq!(host.runner.pending_steers(), 1);
            assert!(waiting(&host).is_empty());
            release.send(()).unwrap();
            next_turn(&mut host).await;
            let requests = endpoint.turn_requests();
            assert_eq!(requests.len(), 2);
            assert!(!requests[0].contains("Direct λ"));
            assert_eq!(requests[1].matches("Direct λ").count(), 1);
            endpoint.shutdown();
        }
    }

    #[tokio::test]
    async fn busy_enter_explains_real_bindings_privately_without_steering_or_pausing() {
        for mini in [None, Some(8)] {
            let (_fixture, mut host, endpoint, release) = pending_steers::held_turn().await;
            host.state.mini_replay = mini;
            queue_text(&mut host, "earlier").await;
            host_type(&mut host, "keep Ω private").await;
            let cursor = host.state.composer.cursor();
            let version = host.state.followups.revision();
            let entries = host.state.transcript.len();
            for (profile, shown, absent) in [
                (r#"{}"#, "Ctrl+Q", "F6 queue"),
                (r#"{"prompt.queue":"f6"}"#, "F6", "Ctrl+X Enter"),
                (
                    r#"{"prompt_queue":"none","app.toggle.paste_summary":"f8"}"#,
                    "Ctrl+Q",
                    "F8",
                ),
                (
                    r#"{"prompt_queue":"<leader>j","leader":"f11"}"#,
                    "F11 J",
                    "Ctrl+X Enter",
                ),
            ] {
                host.state.keymap = serde_json::from_str(profile).unwrap();
                physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
                let screen = display(&mut host, 116, 28);
                let line = screen
                    .split_once("Draft kept")
                    .expect("busy Enter guidance")
                    .1;
                assert!(
                    line.contains(shown)
                        && line.contains("Ctrl+S")
                        && line.contains("queue")
                        && !line.contains(absent),
                    "{line}"
                );
                assert!(!line.contains("private") && !line.contains("earlier"));
                let short = display(&mut host, 17, 20);
                assert!(short.contains("Draft kept") && !short.contains("Ctrl+"));
                assert_eq!(host.state.composer.cursor(), cursor);
                assert_eq!(host.state.composer.text(), "keep Ω private");
                assert_eq!(waiting(&host), ["earlier"]);
                assert_eq!(host.state.followups.revision(), version);
                assert!(host.state.followups.running(host.session_id));
                assert_eq!(host.state.transcript.len(), entries);
                assert_eq!(host.runner.pending_steers(), 0);
                assert_eq!(endpoint.turn_requests().len(), 1);
                for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
                    physical_key(&mut host, KeyCode::Left, KeyModifiers::NONE).await;
                    physical_key(&mut host, KeyCode::Right, KeyModifiers::NONE).await;
                    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                        KeyCode::Enter,
                        KeyModifiers::NONE,
                        kind,
                    )))
                    .await;
                    assert!(!display(&mut host, 110, 24).contains("Draft kept"));
                }
            }
            host.state.keymap = Default::default();
            host.state.composer.clear();
            host.handle_terminal_event(Event::Paste("pasted content".to_owned()))
                .await;
            physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            assert_eq!(host.state.composer.text(), "pasted content");
            assert!(!display(&mut host, 110, 24).contains("Draft kept"));
            assert!(host.state.followups.running(host.session_id));
            host.state.composer.clear();
            host_type(&mut host, "direct").await;
            physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            assert!(display(&mut host, 110, 24).contains("Draft kept"));
            host.handle_terminal_event(Event::FocusLost).await;
            host.handle_terminal_event(Event::FocusGained).await;
            assert!(!display(&mut host, 110, 24).contains("Draft kept"));
            physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
            host.state.composer.set_text("/clear");
            assert!(!display(&mut host, 110, 24).contains("Draft kept"));
            host.runner.cancel();
            drop(release);
            next_turn(&mut host).await;
            assert_eq!(endpoint.turn_requests().len(), 1);
            endpoint.shutdown();
        }
    }

    #[tokio::test]
    async fn busy_enter_needs_a_fresh_queue_label_and_cannot_restore_a_row_before_review() {
        const CUE: &str = "Enter pauses and reviews queue";
        for mouse in [true, false] {
            let (_fixture, mut host, endpoint, release) = pending_steers::held_turn().await;
            host.state.mini_replay = (!mouse).then_some(10);
            host.state.view.mouse_capture = mouse;
            queue_text(&mut host, "queued private").await;
            let session = host.session_id;
            let repo = host.runtime.repository.clone();
            let owner = Arc::clone(&host.checkout_owner);
            let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            for case in [
                "missing",
                "repeat",
                "modifier",
                "editor",
                "owner",
                "job",
                "archive",
                "resize",
                "epoch",
                "focus",
                "tiny",
                "pointer",
                "nonphysical",
                "release",
                "selected tool",
                "worker",
                "picker",
                "files",
                "session",
                "reassigned",
            ] {
                if case != "missing" {
                    let frame = paint(&mut host, 112, 28);
                    let text: String = frame.content().iter().map(|c| c.symbol()).collect();
                    assert!(text.contains(CUE), "{case} {text}");
                }
                let mut key = enter;
                match case {
                    "repeat" => key.kind = KeyEventKind::Repeat,
                    "release" => key.kind = KeyEventKind::Release,
                    "selected tool" => host.state.selected_tool = Some(0),
                    "modifier" => key.modifiers = KeyModifiers::CONTROL,
                    "editor" => {
                        host.state.composer.set_text("other");
                        host.state.composer.clear();
                    }
                    "owner" => host.checkout_owner = Arc::new(()),
                    "job" => host.job_seq += 1,
                    "archive" => repo.set_session_archived(session, true).unwrap(),
                    "resize" => {
                        host.handle_terminal_event(Event::Resize(112, 28)).await;
                    }
                    "epoch" => host.state.transcript_epoch += 1,
                    "focus" => {
                        host.handle_terminal_event(Event::FocusLost).await;
                        host.handle_terminal_event(Event::FocusGained).await;
                    }
                    "tiny" => {
                        paint(&mut host, 24, 12);
                    }
                    "pointer" if mouse => {
                        let p = point(&mut host, 0, "1 queued");
                        left(&mut host, Down(Left), p).await;
                    }
                    "pointer" => continue,
                    "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
                    "picker" => host.state.picker_barrier = true,
                    "files" => host.state.clipboard_barrier = true,
                    "session" => host.state.session_id = Some(Uuid::new_v4()),
                    "reassigned" => {
                        repo.set_session_agent(session, Some("reassigned")).unwrap();
                    }
                    _ => {}
                }
                if case == "nonphysical" {
                    assert!(host.state.handle_key(key, Instant::now()).is_empty());
                } else {
                    host.handle_terminal_event(Event::Key(key)).await;
                }
                assert!(host.state.overlay.is_none(), "{case}");
                assert!(host.state.followups.running(session), "{case}");
                if case == "modifier" {
                    // Ctrl+Enter retains its documented newline behavior.
                    assert_eq!(host.state.composer.text(), "\n");
                    physical_key(&mut host, KeyCode::Backspace, KeyModifiers::NONE).await;
                }
                assert!(host.state.composer.is_empty(), "{case}");
                match case {
                    "owner" => host.checkout_owner = Arc::clone(&owner),
                    "job" => host.job_seq -= 1,
                    "archive" => repo.set_session_archived(session, false).unwrap(),
                    "selected tool" => host.state.selected_tool = None,
                    "worker" => host.state.worker_parent = None,
                    "picker" => host.state.picker_barrier = false,
                    "files" => host.state.clipboard_barrier = false,
                    "session" => host.state.session_id = Some(session),
                    "reassigned" => {
                        repo.set_session_agent(session, None).unwrap();
                    }
                    _ => {}
                }
            }
            assert_eq!(waiting(&host), ["queued private"]);
            paint(&mut host, 112, 28);
            host.handle_terminal_event(Event::Key(enter)).await;
            assert!(
                matches!(&host.state.overlay,Overlay::Queue(menu) if menu.click_wait && menu.selection()==Some(0))
            );
            assert!(!host.state.followups.running(session));
            for code in [KeyCode::Enter, KeyCode::Delete] {
                physical_key(&mut host, code, KeyModifiers::NONE).await;
            }
            assert!(host.state.composer.is_empty() && host.awaiting_confirmation_frame());
            assert!(display(&mut host, 112, 28).contains("queued private"));
            physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
            release.send(()).unwrap();
            next_turn(&mut host).await;
            assert_eq!(waiting(&host), ["queued private"]);
            assert_eq!(endpoint.turn_requests().len(), 1);
            endpoint.shutdown();
        }
    }

    #[tokio::test]
    async fn queue_label_only_accepts_visibly_owned_matching_clicks() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        prepare_queue_job(&mut host);
        queue_text(&mut host, "hold").await;
        for case in [
            "drag", "other", "modifier", "outside", "hint", "preview", "resize", "reflow", "epoch",
            "job", "owner", "session", "modal", "archive", "agent", "off", "changed",
        ] {
            let p = point(&mut host, 0, "1 queued");
            let start = match case {
                "hint" => (p.0 + 12, p.1),
                "preview" => (p.0 + 42, p.1),
                _ => p,
            };
            let button = if case == "other" { Right } else { Left };
            let modifiers = if case == "modifier" {
                KeyModifiers::SHIFT
            } else {
                KeyModifiers::NONE
            };
            mouse(&mut host, Down(button), start, modifiers).await;
            let old = Arc::clone(&host.checkout_owner);
            let session = host.session_id;
            let repo = host.runtime.repository.clone();
            match case {
                "drag" => left(&mut host, Drag(Left), p).await,
                "resize" => {
                    host.handle_terminal_event(Event::Resize(116, 27)).await;
                }
                "reflow" => {
                    paint(&mut host, 110, 27);
                }
                "epoch" => host.state.transcript_epoch += 1,
                "job" => host.job_seq += 1,
                "owner" => host.checkout_owner = Arc::new(()),
                "session" => host.state.session_id = Some(Uuid::new_v4()),
                "modal" => host.state.overlay = Overlay::Help,
                "archive" => {
                    repo.set_session_archived(session, true).unwrap();
                }
                "agent" => {
                    repo.set_session_agent(session, Some("changed")).unwrap();
                }
                "off" => host.state.view.mouse_capture = false,
                "changed" => {
                    host.state.composer.set_text("also hold");
                    host.state.queue_draft(session, host.job_seq);
                }
                _ => {}
            }
            let end = if case == "outside" {
                (p.0 + 1, p.1)
            } else {
                start
            };
            mouse(&mut host, Up(button), end, modifiers).await;
            assert!(!matches!(host.state.overlay, Overlay::Queue(_)), "{case}");
            assert!(host.state.followups.running(session), "{case}");
            match case {
                "job" => host.job_seq -= 1,
                "owner" => host.checkout_owner = old,
                "session" => host.state.session_id = Some(session),
                "modal" => host.state.overlay = Overlay::None,
                "archive" => {
                    repo.set_session_archived(session, false).unwrap();
                }
                "agent" => {
                    repo.set_session_agent(session, None).unwrap();
                }
                "off" => host.state.view.mouse_capture = true,
                _ => {}
            }
        }
        assert_eq!(waiting(&host), ["hold", "also hold"]);
        for (w, h) in [(6, 24), (110, 2)] {
            paint(&mut host, w, h);
            assert!(host.state.queue_labels.iter().all(Option::is_none));
            assert!(host.queue_pointer.is_none());
        }
        host.state.view.mouse_capture = false;
        paint(&mut host, 116, 27);
        assert!(host.queue_pointer.is_none());
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }
}

mod append {
    use super::*;

    fn ticket(host: &mut Host) -> Effect {
        let effects = host.state.handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            Instant::now(),
        );
        assert!(matches!(effects.as_slice(), [Effect::AppendQueued(_)]));
        effects.into_iter().next().unwrap()
    }

    async fn undo(host: &mut Host) {
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Char('_'),
            KeyModifiers::CONTROL,
        )))
        .await;
    }

    #[tokio::test]
    async fn ctrl_u_appends_exact_text_and_undo_returns_the_row_and_original_editor() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        prepare_steer_job(&mut host);
        for text in ["first", "second 🐚\ncontinued", "third"] {
            queue_text(&mut host, text).await;
        }
        host.state.composer.set_text("my 漢 draft");
        host.state.composer.insert_str("!");
        host.state.composer.move_left();
        let caret = host.state.composer.cursor();
        workspace_shortcut(&mut host, 'q').await;
        assert!(display(&mut host, 112, 28).contains("Ctrl+U Append"));
        host_key_plain(&mut host, KeyCode::Down).await;
        ctrl_key(&mut host, 'u').await;
        assert_eq!(host.state.composer.text(), "my 漢 draft!");
        assert_eq!(waiting(&host).len(), 3);
        assert!(!display(&mut host, 32, 8).contains("Ctrl+U Append"));
        ctrl_key(&mut host, 'u').await;
        assert_eq!(waiting(&host).len(), 3);
        let screen = display(&mut host, 112, 28);
        assert!(
            screen.contains("› 2  second")
                && screen.contains("Ctrl+U Append")
                && screen.contains("Ctrl+S Review steer")
        );
        let repeat = KeyEvent::new_with_kind(
            KeyCode::Char('u'),
            KeyModifiers::CONTROL,
            KeyEventKind::Repeat,
        );
        assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
        let action = ticket(&mut host);
        assert!(!format!("{action:?}").contains("continued"));
        host.execute_effect(action.clone()).await;
        host.execute_effect(action).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(
            host.state.composer.text(),
            "my 漢 draft!\n\nsecond 🐚\ncontinued"
        );
        assert_eq!(
            host.state.composer.cursor(),
            host.state.composer.chars().len()
        );
        assert_eq!(waiting(&host), ["first", "third"]);
        for key in [KeyCode::Enter, KeyCode::F(8)] {
            host_key_plain(&mut host, key).await;
        }
        for ch in ['s', 'q', 'u'] {
            ctrl_key(&mut host, ch).await;
        }
        assert_eq!(host.runner.pending_steers(), 0);
        assert_eq!(
            host.state.composer.text(),
            "my 漢 draft!\n\nsecond 🐚\ncontinued"
        );
        assert!(host.state.composer.history().is_empty());
        complete(&mut host).await;
        assert!(host.active_job.is_none());
        display(&mut host, 112, 28);
        host.state.composer.insert_str("user edit");
        undo(&mut host).await;
        assert_eq!(
            host.state.composer.text(),
            "my 漢 draft!\n\nsecond 🐚\ncontinued"
        );
        undo(&mut host).await;
        assert_eq!(host.state.composer.text(), "my 漢 draft!");
        assert_eq!(host.state.composer.cursor(), caret);
        assert_eq!(waiting(&host), ["first", "second 🐚\ncontinued", "third"]);
        assert!(!host.state.followups.running(host.session_id));
        display(&mut host, 112, 28);
        ctrl_key(&mut host, '.').await;
        assert_eq!(host.state.composer.text(), "my 漢 draft!");
        undo(&mut host).await;
        assert_eq!(host.state.composer.text(), "my 漢 draft");
        ctrl_key(&mut host, '.').await;
        assert_eq!(host.state.composer.text(), "my 漢 draft!");
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn merge_refuses_ineligible_sources_and_changed_owners_without_touching_either_side() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        fixture.write_workspace_file("attached.pdf", "%PDF-1.7\noriginal\n%%EOF");
        for case in [
            "permission",
            "cancel",
            "agent",
            "archive",
            "job",
            "epoch",
            "resize",
            "focus",
            "selection",
            "mark",
            "files",
            "caret",
            "revision",
            "paste",
            "protected",
            "context",
            "shell",
            "slash",
            "huge",
            "saved",
            "handoff",
        ] {
            let mut host = test_host(&fixture).await;
            prepare_steer_job(&mut host);
            let mut context = String::from("prompt");
            opencode_core::agent::append_local_context(&mut context, "foo", "placeholder", false);
            let row = match case {
                "context" => context.as_str(),
                "handoff" => "[Forwarded from chat someone] request",
                "protected" => "holds a synthetic example value",
                _ => "ordinary queued prompt",
            };
            queue_text(&mut host, row).await;
            queue_text(&mut host, "another").await;
            let draft = match case {
                "shell" => "!pwd".to_owned(),
                "slash" => "/new".to_owned(),
                "huge" => "é".repeat(8192),
                _ => "typed draft".to_owned(),
            };
            host.state.composer.set_text(&draft);
            workspace_shortcut(&mut host, 'q').await;
            let painted = display(&mut host, 112, 28);
            let action = if matches!(case, "shell" | "slash" | "huge") {
                assert!(!painted.contains("Ctrl+U Append"));
                ctrl_key(&mut host, 'u').await;
                assert_eq!(host.state.composer.text(), draft, "{case}");
                assert_eq!(waiting(&host), [row, "another"], "{case}");
                None
            } else {
                Some(ticket(&mut host))
            };
            let session = host.session_id;
            let repo = host.runtime.repository.clone();
            match case {
                "cancel" => host.state.cancelling = true,
                "permission" => host.state.apply_event(&AgentEvent::PermissionRequested {
                    request: PermissionRequest {
                        id: Uuid::new_v4(),
                        session_id: session,
                        action: PermissionAction::Read,
                        target: "note.txt".into(),
                        description: None,
                    },
                }),
                "agent" => {
                    repo.set_session_agent(session, Some("different")).unwrap();
                }
                "archive" => {
                    repo.set_session_archived(session, true).unwrap();
                }
                "job" => host.job_seq += 1,
                "epoch" => host.state.transcript_epoch += 1,
                "resize" => {
                    host.handle_terminal_event(Event::Resize(108, 30)).await;
                }
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                "selection" => host_key_plain(&mut host, KeyCode::Down).await,
                "mark" => host.state.composer.note_file(0, "typed", false),
                "files" => {
                    host.state
                        .pending_files
                        .append(&fixture.workspace.join("attached.pdf"))
                        .unwrap();
                }
                "caret" => host.state.composer.move_left(),
                "revision" => host.state.followups.pause(),
                "paste" => host.state.handle_paste("another"),
                "protected" => {
                    host.secret_store
                        .set(
                            &host.runtime.workspace_root,
                            "SAFE_QUEUE",
                            "synthetic example value",
                            EnvSecretScope::Project,
                        )
                        .unwrap();
                }
                "saved" => host.state.composer.set_external_prompt(&draft),
                _ => {}
            }
            if let Some(action) = action {
                host.execute_effect(action).await;
            }
            assert_eq!(waiting(&host), [row, "another"], "{case}");
            assert_eq!(host.state.composer.text(), draft, "{case}");
            assert!(!host.state.followups.running(session), "{case}");
            assert!(host.state.composer.history().is_empty());
        }
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn queue_recovery_keys_on_blocked_undo_never_target_a_different_queue() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        prepare_steer_job(&mut host);
        queue_text(&mut host, "appended").await;
        host.state.composer.set_text("unchanged");
        workspace_shortcut(&mut host, 'q').await;
        assert!(display(&mut host, 112, 28).contains("Ctrl+U Append"));
        ctrl_key(&mut host, 'u').await;
        display(&mut host, 112, 28);
        let session = host.session_id;
        host.state.session_id = Some(Uuid::new_v4());
        undo(&mut host).await;
        queue_notice(
            &mut host,
            "Can't return this prompt to the paused queue. Draft kept.",
        );
        host.state.session_id = Some(session);
        let mut fresh = crate::tui::state::Composer::default();
        for n in 0..5 {
            let pending = fresh.take_accepted_steer(format!("waiting {n}"));
            host.state.followups.park_withdrawn(session, pending);
        }
        host.state.keymap = serde_json::from_str(r#"{"session.queued_prompts":"f6"}"#).unwrap();
        undo(&mut host).await;
        queue_notice(
            &mut host,
            "Can't return this prompt to the paused queue. Draft kept. Check F6 before undoing.",
        );
        physical_key(&mut host, KeyCode::F(6), KeyModifiers::NONE).await;
        assert!(display(&mut host, 120, 30).contains("Queued prompts"));
        assert_eq!(host.state.composer.text(), "unchanged\n\nappended");
        assert_eq!(
            waiting(&host),
            [
                "waiting 0",
                "waiting 1",
                "waiting 2",
                "waiting 3",
                "waiting 4"
            ]
        );
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn undo_never_evicts_from_another_or_full_queue_and_the_original_edit_survives() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        prepare_steer_job(&mut host);
        queue_text(&mut host, "ok").await;
        let draft = "é".repeat((16 * 1024 - 4) / 2);
        host.state.composer.set_text(&draft);
        workspace_shortcut(&mut host, 'q').await;
        assert!(display(&mut host, 112, 28).contains("Ctrl+U Append"));
        ctrl_key(&mut host, 'u').await;
        let merged = format!("{draft}\n\nok");
        assert_eq!(host.state.composer.text(), merged);
        assert_eq!(merged.len(), 16 * 1024);
        display(&mut host, 112, 28);
        let session = host.session_id;
        host.state.session_id = Some(Uuid::new_v4());
        undo(&mut host).await;
        assert_eq!(host.state.composer.text(), merged);
        assert!(host.state.queued().is_none());
        host.state.session_id = Some(session);
        let mut fresh = crate::tui::state::Composer::default();
        for n in 0..5 {
            let pending = fresh.take_accepted_steer(format!("kept {n}"));
            host.state.followups.park_withdrawn(session, pending);
        }
        undo(&mut host).await;
        assert_eq!(host.state.composer.text(), merged);
        assert_eq!(
            waiting(&host),
            ["kept 0", "kept 1", "kept 2", "kept 3", "kept 4"]
        );
        assert!(display(&mut host, 112, 28).contains("Draft kept"));
        assert_eq!(
            host.state.followups.remove(session, 4).as_deref(),
            Some("kept 4")
        );
        undo(&mut host).await;
        assert_eq!(host.state.composer.text(), draft);
        assert_eq!(
            waiting(&host),
            ["ok", "kept 0", "kept 1", "kept 2", "kept 3"]
        );
        assert!(!host.state.followups.running(session));
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn merge_provenance_tracks_plain_rows_through_reorder_and_refuses_recall_and_short_paste()
    {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        prepare_steer_job(&mut host);
        host.state.handle_paste("pasted source");
        ctrl_key(&mut host, 'q').await;
        queue_text(&mut host, "typed source").await;
        host.state.composer.set_text("draft");
        workspace_shortcut(&mut host, 'q').await;
        assert!(!display(&mut host, 112, 28).contains("Ctrl+U Append"));
        ctrl_key(&mut host, 'u').await;
        assert_eq!(waiting(&host), ["pasted source", "typed source"]);
        host_key(&mut host, KeyCode::Down, KeyModifiers::SHIFT).await;
        assert_eq!(waiting(&host), ["typed source", "pasted source"]);
        assert!(!display(&mut host, 112, 28).contains("Ctrl+U Append"));
        host_key_plain(&mut host, KeyCode::Up).await;
        assert!(display(&mut host, 112, 28).contains("Ctrl+U Append"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        host.state.composer.clear();
        host.state.handle_paste("pasted draft");
        workspace_shortcut(&mut host, 'q').await;
        assert!(!display(&mut host, 112, 28).contains("Ctrl+U Append"));
        ctrl_key(&mut host, 'u').await;
        assert_eq!(host.state.composer.text(), "pasted draft");
        host_key_plain(&mut host, KeyCode::Esc).await;
        host.state.composer.record_prompt("old prompt");
        assert!(host.state.composer.history_prev());
        workspace_shortcut(&mut host, 'q').await;
        assert!(!display(&mut host, 112, 28).contains("Ctrl+U Append"));
        ctrl_key(&mut host, 'u').await;
        assert_eq!(host.state.composer.text(), "old prompt");
        assert_eq!(waiting(&host), ["typed source", "pasted source"]);
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }
}

async fn recovery_key(host: &mut Host, ch: char) {
    physical_key(host, KeyCode::Char(ch), KeyModifiers::CONTROL).await;
}

async fn settled_interrupt(
    prompt: &str,
    mini: Option<usize>,
    prior: bool,
) -> (MockAnthropic, TuiFixture, Host, Vec<Message>) {
    let (arrived, started) = tokio::sync::oneshot::channel();
    let (unblock, hold) = tokio::sync::oneshot::channel();
    let provider = MockAnthropic::start_with_gate(Vec::new(), Some((arrived, hold))).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut options = f.options();
    options.mini_replay = mini;
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let mut host = Host::new(runtime, options).unwrap();
    let id = host.session_id;
    host.rename_session(id, "Interrupt test".into());
    f.write_workspace_file("kept.txt", "unchanged");
    if prior {
        let rows = [
            Message::text(id, Role::User, "OLDER_HIDDEN", 10),
            Message::text(id, Role::Assistant, "earlier reply", 11),
            Message::text(id, Role::User, "earlier visible", 12),
            Message::text(id, Role::Assistant, "retained answer", 13),
        ];
        for row in &rows {
            host.runtime.repository.append_message(row).unwrap();
        }
        host.runtime
            .snapshot_manager
            .snapshot(id, rows[3].id, &[f.workspace.join("kept.txt")])
            .await
            .unwrap();
        f.write_workspace_file("kept.txt", "prior edit");
        let row = host.runtime.repository.get_session(id).unwrap().unwrap();
        host.state.begin_session(&row, &rows);
    }
    host.state.composer.set_text(prompt);
    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    tokio::time::timeout(Duration::from_secs(12), started)
        .await
        .unwrap()
        .unwrap();
    host.handle_agent_event(AgentEvent::ReasoningDelta {
        session_id: id,
        message_id: Uuid::new_v4(),
        delta: "working".into(),
    });
    physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
    let _ = unblock.send(());
    let stored = host.runtime.repository.load_messages(id).unwrap();
    assert_eq!(stored.len(), if prior { 5 } else { 1 });
    assert!(display(&mut host, 100, 30).contains("Ctrl+X S"));
    (provider, f, host, stored)
}

async fn saved_interrupt(
    prompt: &str,
    mini: Option<usize>,
    prior: bool,
) -> (MockAnthropic, TuiFixture, Host, Vec<Message>) {
    let (provider, f, mut host, stored) = settled_interrupt(prompt, mini, prior).await;
    recover_shortcut(&mut host).await;
    // The first Ctrl+U cannot queue a review before its button appears.
    recovery_key(&mut host, 'u').await;
    let page = display(&mut host, 100, 26);
    assert!(
        page.contains("Ctrl+U review undo") && page.contains("Ctrl+Y fork"),
        "{page}"
    );
    recovery_key(&mut host, 'u').await;
    (provider, f, host, stored)
}

fn show_interrupted_undo(host: &mut Host) -> bool {
    host.refresh_interruption_notice();
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 28)).unwrap();
    let drawn = terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    host.paint_interruption_frame(drawn.buffer);
    host.undo_frame.is_some()
}

fn undo_profile(host: &mut Host) {
    host.state.keymap = serde_json::from_str(
        r#"{"keybinds":{"session.undo":["<leader>u","f5"],"session.redo":"f6"}}"#,
    )
    .unwrap();
}

#[tokio::test]
async fn interruption_keys_follow_the_current_profile_and_keep_fork_available() {
    for mini in [None, Some(3)] {
        for (profile, marker) in [
            (r#"{"keybinds":{"leader":"f11"}}"#, "F11 S to review"),
            (
                r#"{"keybinds":{"leader":false,"session.undo":"f5"}}"#,
                "F5 to review",
            ),
            (r#"{"keybinds":{"leader":false}}"#, "Use /fork to review"),
            (
                r#"{"keybinds":{"leader":"f11","session.undo":"f5"}}"#,
                "F11 S or F5 to review",
            ),
        ] {
            let (provider, _f, mut host, stored) =
                settled_interrupt("latest visible input", mini, true).await;
            let id = host.session_id;
            host.state.keymap = serde_json::from_str(profile).unwrap();
            assert_eq!(show_interrupted_undo(&mut host), marker.contains("F5"));
            let frame = display(&mut host, 110, 30);
            assert!(frame.contains(marker), "{marker}");
            assert!(!frame.contains("Ctrl+X S to review") && !frame.contains("Unbound"));
            if marker.contains("F5") {
                // A stale frame showing the prior binding is insufficient.
                let mut stale =
                    ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 110, 28));
                stale.set_string(1, 1, "Ctrl+X S to review", ratatui::style::Style::default());
                host.paint_interruption_frame(&stale);
                physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await;
                assert!(host.state.overlay.is_none());
                assert!(show_interrupted_undo(&mut host));
                physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await;
            } else if marker.contains("/fork") {
                host_type(&mut host, "/fork").await;
                physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
                assert!(
                    matches!(&host.state.overlay,Overlay::Fork(menu) if menu.preview.is_none() && menu.rows.len()>1)
                );
            } else {
                physical_key(&mut host, KeyCode::F(11), KeyModifiers::NONE).await;
                physical_key(&mut host, KeyCode::Char('s'), KeyModifiers::NONE).await;
            }
            if !marker.contains("/fork") {
                recovery_key(&mut host, 'y').await;
                let page = display(&mut host, 110, 28);
                assert!(
                    page.contains("Ctrl+Y fork") && page.contains("latest visible input"),
                    "{marker}"
                );
            }
            assert_eq!(host.session_id, id);
            assert_eq!(host.runtime.repository.load_messages(id).unwrap(), stored);
            assert_eq!(provider.turn_requests().len(), 1);
            host.runtime.shutdown().await;
            provider.shutdown();
        }
    }
}

#[tokio::test]
async fn interruption_keys_do_not_edit_unrelated_notices_or_authorize_an_old_profile() {
    let (provider, _f, mut host, stored) = settled_interrupt("current text", Some(12), false).await;
    let id = host.session_id;
    let old = host.state.transcript.len();
    undo_profile(&mut host);
    assert!(show_interrupted_undo(&mut host));
    assert!(display(&mut host, 110, 28).contains("Ctrl+X S or Ctrl+X U to review"));
    host.state.keymap =
        serde_json::from_str(r#"{"keybinds":{"leader":false,"session.undo":"f5"}}"#).unwrap();
    physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await;
    assert!(host.state.overlay.is_none());
    assert!(show_interrupted_undo(&mut host));
    assert_eq!(host.state.transcript.len(), old);
    let item=host.state.transcript.iter_mut().find(|entry|{
        matches!(entry,TranscriptEntry::Notice{text,..} if text.starts_with("F5 to review"))
    }).unwrap();
    *item = TranscriptEntry::Notice {
        kind: NoticeKind::Info,
        text: "An unrelated message".into(),
    };
    undo_profile(&mut host);
    assert!(!show_interrupted_undo(&mut host));
    let frame = display(&mut host, 110, 28);
    assert!(frame.contains("An unrelated message") && !frame.contains("Ctrl+X S to review"));
    physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.runtime.repository.load_messages(id).unwrap(), stored);
    assert_eq!(provider.turn_requests().len(), 1);
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn interruption_keys_never_offer_saved_undo_or_fork_for_an_unsaved_prompt() {
    for (profile, label, code) in [
        (
            r#"{"keybinds":{"leader":false,"session.undo":"f5"}}"#,
            "Press Up to recall",
            KeyCode::Up,
        ),
        (
            r#"{"keybinds":{"leader":false,"prompt.history.previous":"f6"}}"#,
            "Press F6 to recall",
            KeyCode::F(6),
        ),
        (
            r#"{"keybinds":{"leader":"f11","session.undo":"f5"}}"#,
            "F11 S to recover",
            KeyCode::F(11),
        ),
    ] {
        let mock = MockAnthropic::start().await;
        let f = TuiFixture::new(&mock.base_url);
        let mut host = test_host(&f).await;
        host.state.keymap = serde_json::from_str(profile).unwrap();
        let id = host.session_id;
        let text = "recover only the unsaved line";
        host_type(&mut host, text).await;
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
        let screen = display(&mut host, 110, 28);
        assert!(screen.contains(label), "{label}");
        assert!(
            !screen.contains("F5 to review")
                && !screen.contains("Use /fork")
                && !screen.contains("Ctrl+X S to recover")
        );
        physical_key(&mut host, code, KeyModifiers::NONE).await;
        if code == KeyCode::F(11) {
            physical_key(&mut host, KeyCode::Char('s'), KeyModifiers::NONE).await;
        }
        assert_eq!(host.state.composer.text(), text);
        assert!(
            host.active_job.is_none()
                && host
                    .runtime
                    .repository
                    .load_messages(id)
                    .unwrap()
                    .is_empty()
        );
        assert!(mock.turn_requests().is_empty());
        host.runtime.shutdown().await;
        mock.shutdown();
    }
}

#[tokio::test]
async fn session_undo_targets_only_the_painted_interrupted_prompt_before_earlier_turns() {
    let prompt = "last interrupted Ω request";
    for mini in [None, Some(2)] {
        let (provider, fixture, mut host, stored) = settled_interrupt(prompt, mini, true).await;
        let source = host.session_id;
        let repo = host.runtime.repository.clone();
        undo_profile(&mut host);
        // A mapped key that was already buffered at settlement has no
        // authority over either this interruption or an older prompt.
        physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await;
        assert!(host.state.overlay.is_none());
        assert!(show_interrupted_undo(&mut host));
        if mini.is_some() {
            physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await;
        } else {
            recovery_key(&mut host, 'x').await;
            assert!(show_interrupted_undo(&mut host));
            physical_key(&mut host, KeyCode::Char('u'), KeyModifiers::NONE).await;
        }
        let Overlay::Fork(menu) = &host.state.overlay else {
            panic!("expected a review for the interrupted prompt")
        };
        assert_eq!(menu.rows.len(), 1);
        assert!(menu.interruption.is_some() && menu.undo.is_none());
        assert_eq!(menu.preview.as_ref().unwrap().before, Some(stored[4].id));
        recovery_key(&mut host, 'u').await;
        recovery_key(&mut host, 'y').await;
        assert_eq!(host.session_id, source);
        assert_eq!(repo.load_messages(source).unwrap(), stored);
        let page = display(&mut host, 110, 28);
        assert!(
            page.contains(prompt)
                && page.contains("Ctrl+U review undo")
                && page.contains("Ctrl+Y fork")
        );
        assert!(!page.contains("Tab Preview"));
        if mini.is_some() {
            physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
            assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
            assert!(!show_interrupted_undo(&mut host));
            physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await;
            assert!(display(&mut host, 110, 28).contains("Tab Preview"));
            assert_eq!(host.session_id, source);
        } else {
            recovery_key(&mut host, 'y').await;
            assert_ne!(host.session_id, source);
            assert_eq!(host.state.composer.text(), prompt);
            assert_eq!(repo.load_messages(host.session_id).unwrap().len(), 4);
            physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        }
        assert_eq!(fixture.read_workspace_file("kept.txt"), "prior edit");
        assert_eq!(repo.load_messages(source).unwrap(), stored);
        assert!(host.active_job.is_none());
        assert_eq!(provider.turn_requests().len(), 1);
        host.runtime.shutdown().await;
        provider.shutdown();
    }
}

#[tokio::test]
async fn session_undo_interruption_requires_the_same_live_key_owner_and_visible_notice() {
    for (i, case) in [
        "checkout",
        "policy",
        "newer row",
        "resize",
        "late leader",
        "focus",
        "stale queue",
        "keys",
        "remap",
        "covered",
        "hidden",
        "pasted",
        "synthetic",
        "repeat",
    ]
    .into_iter()
    .enumerate()
    {
        let (provider, f, mut host, _) =
            settled_interrupt("latest request", (i % 2 == 1).then_some(3), true).await;
        let id = host.session_id;
        let repo = host.runtime.repository.clone();
        undo_profile(&mut host);
        assert!(show_interrupted_undo(&mut host), "{case}");
        let mut key = KeyEvent::from(KeyCode::F(5));
        match case {
            "checkout" => host.checkout_owner = Arc::new(()),
            "policy" => f.write_global_config("[permissions]\nread=\"deny\"\n"),
            "newer row" => {
                repo.append_message(&Message::text(
                    id,
                    Role::User,
                    "another client",
                    opencode_core::now_millis(),
                ))
                .unwrap();
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(102, 25)).await;
            }
            "late leader" => {
                host.undo_frame = None;
                recovery_key(&mut host, 'x').await;
                assert!(!show_interrupted_undo(&mut host));
                key = KeyEvent::from(KeyCode::Char('u'));
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "stale queue" => host.state.followups.pause(),
            "keys" => host.state.keymap = serde_json::from_str(r#"{"session.undo":"f5"}"#).unwrap(),
            "remap" => {
                recovery_key(&mut host, 'x').await;
                host.state.keymap = Default::default();
                key = KeyEvent::from(KeyCode::Char('u'));
            }
            "covered" => {
                let blank =
                    ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 110, 28));
                host.paint_interruption_frame(&blank);
                assert!(host.undo_frame.is_none());
            }
            "hidden" => {
                host.state.follow_latest = false;
                assert!(!show_interrupted_undo(&mut host));
            }
            "pasted" => {
                host.handle_terminal_event(Event::Paste("\x18u".into()))
                    .await;
                key.kind = KeyEventKind::Release;
            }
            "synthetic" => {
                host.execute_effect(Effect::ReviewInterruption(id)).await;
                key.kind = KeyEventKind::Release;
            }
            "repeat" => key.kind = KeyEventKind::Repeat,
            _ => unreachable!(),
        }
        let current = repo.load_messages(id).unwrap();
        host.handle_terminal_event(Event::Key(key)).await;
        assert!(
            !matches!(
                host.state.overlay,
                Overlay::Fork(_) | Overlay::Navigation { .. }
            ),
            "{case}"
        );
        assert_eq!(host.session_id, id);
        assert_eq!(repo.load_messages(id).unwrap(), current);
        assert_eq!(provider.turn_requests().len(), 1);
        assert!(host.active_job.is_none());
        host.runtime.shutdown().await;
        provider.shutdown();
    }
}

#[tokio::test]
async fn direct_interrupted_review_binds_the_cancel_transition_and_preserves_a_current_primary() {
    for (i, case) in [
        "checkout before cancel",
        "queue before cancel",
        "editor before cancel",
        "checkout before settlement",
        "queue before settlement",
        "editor before settlement",
        "checkout before preview",
        "queue before preview",
        "editor before preview",
        "changed primary",
        "same primary",
        "same primary",
    ]
    .into_iter()
    .enumerate()
    {
        let (arrived, started) = tokio::sync::oneshot::channel();
        let (release, hold) = tokio::sync::oneshot::channel();
        let provider = MockAnthropic::start_with_gate(Vec::new(), Some((arrived, hold))).await;
        let f = TuiFixture::new(&provider.base_url);
        let custom = case.ends_with("primary");
        if custom {
            f.write_project_agent("coach","---\ndescription: Project guide\nmode: primary\nmodel: test-cheap\ntools: read, glob\n---\nUse workspace references.");
        }
        let mut options = f.options();
        options.mini_replay = (i % 2 == 1).then_some(12);
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let mut host = Host::new(runtime, options).unwrap();
        let id = host.session_id;
        let repo = host.runtime.repository.clone();
        host.rename_session(id, "Latest prompt".into());
        if custom {
            host.switch_agent(Some("coach".into()));
            assert_eq!(host.active_agent.as_deref(), Some("coach"));
        }
        let text = "Prompt on this checkout";
        host.state.composer.set_text(text);
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        tokio::time::timeout(Duration::from_secs(10), started)
            .await
            .unwrap()
            .unwrap();
        let stored = repo.load_messages(id).unwrap();
        assert_eq!(stored.len(), 1);
        match case {
            "checkout before cancel" => host.checkout_owner = Arc::new(()),
            "queue before cancel" => host.state.followups.pause(),
            "editor before cancel" => host.state.composer.set_text(""),
            _ => {}
        }
        if i % 2 == 0 {
            physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
        } else {
            recovery_key(&mut host, 'c').await;
        }
        match case {
            "checkout before settlement" => host.checkout_owner = Arc::new(()),
            "queue before settlement" => host.state.followups.pause(),
            "editor before settlement" => host.state.composer.set_text(""),
            _ => {}
        }
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
        let _ = release.send(());
        match case {
            "checkout before preview" => host.checkout_owner = Arc::new(()),
            "queue before preview" => host.state.followups.pause(),
            "editor before preview" => host.state.composer.set_text(""),
            "changed primary" => host.switch_agent(None),
            "same primary" => {
                assert!(display(&mut host, 110, 28).contains("Ctrl+X S"));
                undo_profile(&mut host);
                show_interrupted_undo(&mut host);
                physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await;
                assert!(host.state.overlay.is_none());
            }
            _ => assert!(host.interrupted_prompt.is_none(), "{case}"),
        }
        recover_shortcut(&mut host).await;
        if case == "same primary" {
            recovery_key(&mut host, 'y').await;
            assert_eq!(host.session_id, id);
            let screen = display(&mut host, 110, 28);
            assert!(screen.contains(text) && screen.contains("Ctrl+Y fork"));
            recovery_key(&mut host, 'y').await;
            assert_ne!(host.session_id, id);
            assert_eq!(host.active_agent.as_deref(), Some("coach"));
            assert_eq!(host.state.composer.text(), text);
            assert!(repo.load_messages(host.session_id).unwrap().is_empty());
        } else {
            assert!(
                host.state.overlay.is_none() && host.state.composer.is_empty(),
                "{case}"
            );
            assert_eq!(host.session_id, id);
        }
        assert_eq!(repo.load_messages(id).unwrap(), stored);
        assert!(host.active_job.is_none());
        assert_eq!(provider.turn_requests().len(), 1);
        host.runtime.shutdown().await;
        provider.shutdown();
    }
}

#[tokio::test]
async fn direct_interrupted_review_rejects_a_replaced_checkout_before_restoring_unsaved_text() {
    let mock = MockAnthropic::start().await;
    let f = TuiFixture::new(&mock.base_url);
    let mut host = test_host(&f).await;
    let id = host.session_id;
    host.state.composer.set_text("unsaved draft");
    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
    physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
    assert!(display(&mut host, 110, 28).contains("recover the unsent prompt"));
    host.checkout_owner = Arc::new(());
    recover_shortcut(&mut host).await;
    assert_eq!(host.session_id, id);
    assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
    assert!(host
        .runtime
        .repository
        .load_messages(id)
        .unwrap()
        .is_empty());
    assert!(mock.turn_requests().is_empty());
    host.runtime.shutdown().await;
    mock.shutdown();
}

#[tokio::test]
async fn direct_interrupted_review_cannot_cross_checkout_draft_or_queue_changes() {
    let mut changed = Vec::new();
    for (i, (action, case)) in [
        ('y', "checkout"),
        ('d', "checkout"),
        ('y', "draft"),
        ('d', "draft"),
        ('y', "queue"),
        ('d', "queue"),
        ('y', "policy"),
        ('d', "policy"),
        ('y', "actor"),
        ('d', "actor"),
    ]
    .into_iter()
    .enumerate()
    {
        let mini = (i % 2 == 1).then_some(3);
        let (provider, f, mut host, stored) =
            settled_interrupt("edit only this last prompt", mini, true).await;
        let id = host.session_id;
        let repo = host.runtime.repository.clone();
        let snapshots = repo.list_snapshots(id).unwrap();
        recover_shortcut(&mut host).await;
        let page = display(&mut host, 110, 28);
        assert!(page.contains("Ctrl+U review undo") && page.contains("Ctrl+Y fork"));
        if action == 'd' {
            recovery_key(&mut host, 'u').await;
            assert!(display(&mut host, 110, 28).contains("Ctrl+D move to draft"));
        }
        match case {
            "checkout" => host.checkout_owner = Arc::new(()),
            "draft" => {
                let original = host.state.composer.projection_revision();
                host.state.composer.set_text("");
                assert!(!original.ptr_eq(&host.state.composer.projection_revision()));
            }
            "queue" => host.state.followups.pause(),
            "policy" => f.write_global_config("[permissions]\nread=\"deny\"\n"),
            "actor" => host.active_agent = Some("unrelated".into()),
            _ => unreachable!(),
        }
        recovery_key(&mut host, action).await;
        if host.session_id != id
            || repo.load_messages(id).unwrap() != stored
            || host.session_rows().unwrap().0.len() != 1
            || !host.state.composer.is_empty()
            || host.turn_redo.is_some()
        {
            changed.push((case, action));
        }
        assert_eq!(repo.list_snapshots(id).unwrap(), snapshots);
        assert_eq!(f.read_workspace_file("kept.txt"), "prior edit");
        assert!(host.active_job.is_none() && !host.state.has_files());
        assert_eq!(provider.turn_requests().len(), 1);
        host.runtime.shutdown().await;
        provider.shutdown();
    }
    assert!(
        changed.is_empty(),
        "stale decisions changed these conversations {changed:?}"
    );
}

#[tokio::test]
async fn session_undo_rechecks_the_source_after_review_before_a_fork_or_move() {
    for (mini, action, case) in [
        (None, 'y', "checkout"),
        (Some(4), 'd', "checkout"),
        (None, 'd', "queue"),
        (Some(3), 'y', "policy"),
    ] {
        let (provider, fixture, mut host, stored) =
            settled_interrupt("most recent prompt", mini, true).await;
        let id = host.session_id;
        undo_profile(&mut host);
        assert!(show_interrupted_undo(&mut host));
        physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await;
        assert!(display(&mut host, 110, 28).contains("Ctrl+U review undo"));
        if action == 'd' {
            recovery_key(&mut host, 'u').await;
            assert!(display(&mut host, 110, 28).contains("Ctrl+D move to draft"));
        }
        match case {
            "checkout" => host.checkout_owner = Arc::new(()),
            "queue" => host.state.followups.pause(),
            "policy" => fixture.write_global_config("[permissions]\nread=\"deny\"\n"),
            _ => unreachable!(),
        }
        recovery_key(&mut host, action).await;
        assert_eq!(host.session_id, id);
        assert_eq!(host.runtime.repository.load_messages(id).unwrap(), stored);
        assert_eq!(fixture.read_workspace_file("kept.txt"), "prior edit");
        assert!(host.state.composer.is_empty() && host.turn_redo.is_none());
        assert_eq!(provider.turn_requests().len(), 1);
        host.runtime.shutdown().await;
        provider.shutdown();
    }
}

#[tokio::test]
async fn session_undo_preserves_fork_only_review_for_interrupted_thinking_and_attachments() {
    for (mini, media) in [(Some(20), true), (None, false)] {
        let (provider, _f, mut host, stored) = if media {
            interrupt_with_files(mini, "", "tray").await
        } else {
            interrupt_real_stream(mini, "unchanged").await
        };
        let id = host.session_id;
        undo_profile(&mut host);
        assert!(show_interrupted_undo(&mut host));
        physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await;
        let page = display(&mut host, 110, 28);
        assert!(page.contains("Ctrl+Y fork") && !page.contains("Ctrl+U review undo"));
        assert!(!page.contains("PRIVATE_REASONING") && !page.contains("iVBOR"));
        recovery_key(&mut host, 'u').await;
        recovery_key(&mut host, 'd').await;
        assert_eq!(host.session_id, id);
        assert!(host.state.composer.is_empty() && !host.state.has_files());
        assert_eq!(host.runtime.repository.load_messages(id).unwrap(), stored);
        assert_eq!(provider.turn_requests().len(), 1);
        host.runtime.shutdown().await;
        provider.shutdown();
    }
}

#[tokio::test]
async fn interrupted_prompt_can_move_to_its_own_draft_and_redo_without_refilling_mini() {
    let prompt = "reword this Ω request";
    for (mini, prior) in [(None, false), (None, true), (Some(2), true)] {
        let (provider, f, mut host, stored) = saved_interrupt(prompt, mini, prior).await;
        let id = host.session_id;
        let before = host.state.rewind_window.clone();
        let snapshots = host.runtime.repository.list_snapshots(id).unwrap();
        let unchanged = f.read_workspace_file("kept.txt");
        recovery_key(&mut host, 'd').await;
        assert_eq!(host.runtime.repository.load_messages(id).unwrap(), stored);
        let page = display(&mut host, 96, 25);
        for label in [
            "Remove from this chat.",
            "Files stay unchanged.",
            "Ctrl+D move to draft",
            "/redo turn",
            prompt,
        ] {
            assert!(page.contains(label), "{label}: {page}");
        }
        assert!(!page.contains("Ctrl+Y fork"));
        // Fork and redo shortcuts cannot confirm this operation.
        recovery_key(&mut host, 'y').await;
        let key = KeyEvent::new_with_kind(
            KeyCode::Char('d'),
            KeyModifiers::CONTROL,
            KeyEventKind::Repeat,
        );
        host.handle_terminal_event(Event::Key(key)).await;
        assert_eq!(host.session_id, id);
        assert_eq!(host.runtime.repository.load_messages(id).unwrap(), stored);
        host.handle_terminal_event(Event::Resize(28, 9)).await;
        recovery_key(&mut host, 'd').await;
        assert!(!display(&mut host, 28, 9).contains("Ctrl+D"));
        recovery_key(&mut host, 'd').await;
        assert_eq!(host.runtime.repository.load_messages(id).unwrap(), stored);
        assert!(display(&mut host, 96, 25).contains("Ctrl+D move to draft"));
        recovery_key(&mut host, 'd').await;
        assert_eq!(host.session_id, id);
        assert_eq!(
            host.runtime.repository.load_messages(id).unwrap(),
            stored[..stored.len() - 1],
            "{:?}",
            host.state.transcript.last()
        );
        assert_eq!(
            host.runtime.repository.list_snapshots(id).unwrap(),
            snapshots
        );
        assert_eq!(f.read_workspace_file("kept.txt"), unchanged);
        assert_eq!(host.state.rewind_window, before);
        assert_eq!(host.state.composer.text(), prompt);
        assert!(host.turn_redo.is_some());
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        assert!(host.active_job.is_none());
        let frame = display(&mut host, 110, 30);
        for label in [
            "Restored prompt",
            "1 message reverted",
            "0 file paths",
            "/redo turn",
        ] {
            assert!(frame.contains(label), "{label}: {frame}");
        }
        assert_eq!(frame.contains("OLDER_HIDDEN"), prior && mini.is_none());
        if prior {
            assert!(frame.contains("retained answer"), "{frame}");
        }
        recovery_key(&mut host, 'p').await;
        host_type(&mut host, "redo turn").await;
        assert!(display(&mut host, 100, 22)
            .to_lowercase()
            .contains("redo turn"));
        physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        let page = display(&mut host, 100, 22);
        assert!(
            page.contains("Clear the unchanged draft") && page.contains("Ctrl+Y Redo"),
            "{page}"
        );
        recovery_key(&mut host, 'y').await;
        assert_eq!(host.runtime.repository.load_messages(id).unwrap(), stored);
        assert_eq!(
            host.runtime.repository.list_snapshots(id).unwrap(),
            snapshots
        );
        assert_eq!(f.read_workspace_file("kept.txt"), unchanged);
        assert!(host.state.composer.is_empty());
        assert!(host.turn_redo.is_none());
        assert_eq!(
            host.state.rewind_window.message_count(),
            before.message_count() + 1
        );
        assert_eq!(
            display(&mut host, 110, 30).contains("OLDER_HIDDEN"),
            prior && mini.is_none()
        );
        assert_eq!(provider.turn_requests().len(), 1);
        provider.shutdown();
    }
}

#[tokio::test]
async fn interrupted_prompt_undo_requires_contiguous_fresh_pages() {
    let prompt = (0..33)
        .map(|i| format!("Line {i} here 東京"))
        .collect::<Vec<_>>()
        .join("\n");
    let (provider, _f, mut host, stored) = saved_interrupt(&prompt, None, false).await;
    let id = host.session_id;
    let page = display(&mut host, 60, 15);
    assert!(
        page.contains("Read all rows") && !page.contains("Ctrl+D"),
        "{page}"
    );
    physical_key(&mut host, KeyCode::End, KeyModifiers::NONE).await;
    let skipped = display(&mut host, 60, 15);
    assert!(
        skipped.contains("Skipped rows") && !skipped.contains("Ctrl+D"),
        "{skipped}"
    );
    recovery_key(&mut host, 'd').await;
    assert_eq!(host.runtime.repository.load_messages(id).unwrap(), stored);
    for pass in 0..2 {
        physical_key(&mut host, KeyCode::Home, KeyModifiers::NONE).await;
        let mut page = display(&mut host, 60, 15);
        for _ in 0..10 {
            if page.contains("Ctrl+D move to draft") {
                break;
            }
            physical_key(&mut host, KeyCode::PageDown, KeyModifiers::NONE).await;
            page = display(&mut host, 60, 15);
        }
        assert!(
            page.contains("Ctrl+D move to draft") && page.contains("Line 32"),
            "{page}"
        );
        if pass == 0 {
            host.handle_terminal_event(Event::FocusLost).await;
            recovery_key(&mut host, 'd').await;
            assert_eq!(host.runtime.repository.load_messages(id).unwrap(), stored);
            host.handle_terminal_event(Event::FocusGained).await;
            assert!(!display(&mut host, 60, 15).contains("Ctrl+D"));
        }
    }
    recovery_key(&mut host, 'd').await;
    assert!(host
        .runtime
        .repository
        .load_messages(id)
        .unwrap()
        .is_empty());
    assert_eq!(host.state.composer.text(), prompt);
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn interrupted_prompt_undo_refuses_stale_or_nonphysical_decisions() {
    for case in [
        "draft",
        "snapshot",
        "append",
        "credentials",
        "changed",
        "owner",
        "epoch",
        "job",
        "paste",
        "back",
        "cancel",
        "effect",
    ] {
        let text = "recover this specific prompt";
        let (provider, f, mut host, stored) = saved_interrupt(text, None, false).await;
        let id = host.session_id;
        let page = display(&mut host, 80, 21);
        assert!(page.contains("Ctrl+D move to draft"), "{case}: {page}");
        match case {
            "draft" => host.state.composer.set_text("unrelated draft"),
            "snapshot" => {
                host.runtime
                    .snapshot_manager
                    .snapshot(id, stored[0].id, &[f.workspace.join("kept.txt")])
                    .await
                    .unwrap();
                f.write_workspace_file("kept.txt", "edited after stop");
            }
            "append" => {
                host.runtime
                    .repository
                    .append_message(&Message::text(
                        id,
                        Role::Assistant,
                        "late response",
                        opencode_core::now_millis(),
                    ))
                    .unwrap();
            }
            "credentials" => f
                .paths
                .auth_store()
                .save_api_key("anthropic", text)
                .unwrap(),
            "changed" => {
                let entry = host
                    .state
                    .transcript
                    .iter_mut()
                    .find(|x| matches!(x, TranscriptEntry::User { .. }))
                    .unwrap();
                *entry = TranscriptEntry::User {
                    text: "changed".into(),
                };
            }
            "owner" => host.state.worker_parent = Some(Uuid::new_v4()),
            "epoch" => host.state.transcript_epoch += 1,
            "job" => host.job_seq += 1,
            "paste" => {
                host.handle_terminal_event(Event::Paste("\u{4}".into()))
                    .await;
            }
            "back" => {
                physical_key(&mut host, KeyCode::Backspace, KeyModifiers::NONE).await;
                let page = display(&mut host, 80, 21);
                assert!(
                    page.contains("Ctrl+Y fork") && !page.contains("Ctrl+D move"),
                    "{page}"
                );
            }
            "cancel" => physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await,
            "effect" => {
                let key = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
                assert!(host.state.handle_key(key, Instant::now()).is_empty());
                host.execute_effect(Effect::ForkPicker {
                    session: id,
                    action: crate::tui::fork_picker::Action::Confirm(Uuid::new_v4()),
                })
                .await;
            }
            _ => unreachable!(),
        }
        let before = host.runtime.repository.load_messages(id).unwrap();
        let snapshots = host.runtime.repository.list_snapshots(id).unwrap();
        let file = f.read_workspace_file("kept.txt");
        let draft = host.state.composer.text();
        if case != "effect" && case != "cancel" {
            recovery_key(&mut host, 'd').await;
        }
        assert_eq!(
            host.runtime.repository.load_messages(id).unwrap(),
            before,
            "{case}"
        );
        assert_eq!(
            host.runtime.repository.list_snapshots(id).unwrap(),
            snapshots,
            "{case}"
        );
        assert_eq!(f.read_workspace_file("kept.txt"), file, "{case}");
        assert_eq!(host.session_id, id, "{case}");
        assert_eq!(host.state.composer.text(), draft, "{case}");
        assert!(host.turn_redo.is_none(), "{case}");
        assert_eq!(provider.turn_requests().len(), 1);
        provider.shutdown();
    }
}

async fn review_resume(host: &mut Host) {
    let screen = display(host, 106, 28);
    assert!(screen.contains("Ctrl+R Resume"), "{screen}");
    ctrl_key(host, 'r').await;
    assert!(!host.state.followups.running(host.session_id));
    let review = display(host, 106, 28);
    assert!(
        review.contains("Resume queued prompts?")
            && review.contains("Ctrl+Y Resume")
            && review.contains("model costs")
            && review.contains(&host.session_id.to_string()),
        "{review}"
    );
    assert!(
        review.contains("1. pending one") && review.contains("2. pending two"),
        "{review}"
    );
    assert!(!review.contains("Ctrl+Y Steer") && !review.contains("keep in draft"));
    assert!(!format!("{:?}", host.state.overlay).contains("pending one"));
}

#[tokio::test]
async fn queue_resume_waits_for_success_and_sends_each_confirmed_row_once_in_order() {
    for cancel in [false, true] {
        let (arrived, ready) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel();
        let provider = MockAnthropic::start_with_gate(
            vec![
                text_sse("initial response"),
                text_sse("one response"),
                text_sse("two response"),
            ],
            Some((arrived, held)),
        )
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.rename_session(host.session_id, "Test".into());
        submit_draft(&mut host, "original").await;
        tokio::time::timeout(Duration::from_secs(10), ready)
            .await
            .unwrap()
            .unwrap();
        queue_text(&mut host, "pending one").await;
        queue_text(&mut host, "pending two").await;
        host.state.composer.set_text("keep in draft");
        host.state.composer.move_left();
        let caret = host.state.composer.cursor();
        workspace_shortcut(&mut host, 'q').await;
        review_resume(&mut host).await;
        let ticket = queue_confirmation(&mut host);
        host.execute_effect(ticket.clone()).await;
        host.execute_effect(ticket).await;
        assert!(host.state.overlay.is_none() && host.state.followups.running(host.session_id));
        assert_eq!(waiting(&host), ["pending one", "pending two"]);
        assert_eq!(provider.turn_requests().len(), 1);
        assert_eq!(host.runner.pending_steers(), 0);
        if cancel {
            host.runner.cancel();
            assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
            assert!(!host.state.followups.running(host.session_id));
            assert_eq!(waiting(&host), ["pending one", "pending two"]);
            assert_eq!(provider.turn_requests().len(), 1);
        } else {
            release.send(()).unwrap();
            for busy in [true, true, false] {
                assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
                assert_eq!(host.state.busy, busy);
            }
            assert!(host.state.queued().is_none());
            let requests = provider.turn_requests();
            assert_eq!(requests.len(), 3);
            for (idx, body) in requests.iter().enumerate() {
                assert_eq!(body.matches("pending one").count(), usize::from(idx >= 1));
                assert_eq!(body.matches("pending two").count(), usize::from(idx >= 2));
                assert!(!body.contains("keep in draft"));
            }
        }
        assert_eq!(host.state.composer.text(), "keep in draft");
        assert_eq!(host.state.composer.cursor(), caret);
        provider.shutdown();
    }
}

#[tokio::test]
async fn queue_resume_cannot_approve_an_unread_changed_or_interrupted_sequence() {
    let endpoint = MockAnthropic::start().await;
    for case in [
        "resize",
        "paste",
        "focus",
        "permission",
        "policy",
        "agent",
        "revision",
        "job",
        "cancel",
        "archive",
        "escape",
    ] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        prepare_steer_job(&mut host);
        let owner = host.session_id;
        for text in ["pending one", "pending two"] {
            queue_text(&mut host, text).await;
        }
        workspace_shortcut(&mut host, 'q').await;
        ctrl_key(&mut host, 'r').await;
        assert!(host.state.displayed_queue_steer().is_none());
        review_resume(&mut host).await;
        let ticket = queue_confirmation(&mut host);
        match case {
            "resize" => {
                host.handle_terminal_event(Event::Resize(70, 19)).await;
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("y\r".into())).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "permission" => host.state.apply_event(&AgentEvent::PermissionRequested {
                request: PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: owner,
                    action: PermissionAction::Read,
                    target: "pending".into(),
                    description: None,
                },
            }),
            "policy" => fixture.write_global_config("[permissions]\nread = 'deny'\n"),
            "agent" => host.state.active_agent = Some("other".into()),
            "revision" => host.state.followups.pause(),
            "job" => host.active_job = Some(host.job_seq + 1),
            "cancel" => host.runner.cancel(),
            "archive" => host
                .runtime
                .repository
                .set_session_archived(owner, true)
                .unwrap(),
            "escape" => host_key_plain(&mut host, KeyCode::Esc).await,
            _ => unreachable!(),
        }
        host.execute_effect(ticket).await;
        assert!(!host.state.followups.running(owner), "{case}");
        assert_eq!(waiting(&host), ["pending one", "pending two"], "{case}");
        assert_eq!(host.runner.pending_steers(), 0);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queue_resume_rejects_filtered_sensitive_and_unread_rows_until_a_complete_review() {
    let endpoint = MockAnthropic::start().await;
    for case in ["filter", "secret", "trimmed", "multiline", "pages"] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        prepare_steer_job(&mut host);
        let long = format!("{} LAST_ROW", "word ".repeat(320));
        let other = match case {
            "secret" => "tui-test-key",
            "trimmed" => " second ",
            "multiline" => "second\nthird",
            "pages" => &long,
            _ => "second",
        };
        queue_text(&mut host, "first").await;
        queue_text(&mut host, other).await;
        workspace_shortcut(&mut host, 'q').await;
        if case == "filter" {
            host.state.handle_paste("first");
        }
        display(&mut host, 72, 18);
        ctrl_key(&mut host, 'r').await;
        ctrl_key(&mut host, 'y').await;
        let first = display(&mut host, 72, 18);
        if case == "pages" {
            assert!(
                first.contains("PgDn to review more") && !first.contains("LAST_ROW"),
                "{first}"
            );
            ctrl_key(&mut host, 'y').await;
            assert!(!host.state.followups.running(host.session_id));
            for _ in 0..30 {
                host_key_plain(&mut host, KeyCode::PageDown).await;
                ctrl_key(&mut host, 'y').await;
                if display(&mut host, 72, 18).contains("Ctrl+Y Resume") {
                    break;
                }
            }
            let last = display(&mut host, 72, 18);
            assert!(
                last.contains("LAST_ROW") && last.contains("Ctrl+Y Resume"),
                "{last}"
            );
            host_key_plain(&mut host, KeyCode::Esc).await;
        } else {
            assert!(!first.contains("Resume queued prompts?"), "{case}: {first}");
            assert!(host.state.displayed_queue_steer().is_none());
        }
        assert!(!host.state.followups.running(host.session_id));
        assert_eq!(waiting(&host), ["first", other]);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn closing_a_paused_queue_neither_resumes_the_shell_nor_submits_waiting_text() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "review fixture".into());
    submit_draft(&mut host, "initial request").await;
    queue_text(&mut host, "HELD_FOLLOWUP").await;
    host.state.composer.set_text("PRIVATE_EDITOR_TEXT");
    workspace_shortcut(&mut host, 'q').await;
    assert!(display(&mut host, 110, 30).contains("1 paused"));
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    let entry = finish_shell(&host, "RESULT_FOR_A_LATER_TURN\n", false);
    let wake = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(wake, Background::ShellCompleted { session_id } if session_id == host.session_id)
    );
    host.handle_background(wake).await;
    host.sync_jobs();
    assert!(host.deferred_shell.is_none() && !host.state.busy);
    assert!(display(&mut host, 110, 30).contains("1 paused"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.sync_jobs();
    // A duplicate, still-debouncing completion cannot release the queue.
    host.handle_background(Background::ShellCompleted {
        session_id: host.session_id,
    })
    .await;
    assert!(host.active_job.is_none() && !host.state.busy && !entry.notice_claimed());
    assert_eq!(waiting(&host), ["HELD_FOLLOWUP"]);
    assert!(!host.state.followups.running(host.session_id));
    assert_eq!(host.state.composer.text(), "PRIVATE_EDITOR_TEXT");
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 1);
    assert!(!requests[0].contains("HELD_FOLLOWUP") && !requests[0].contains("PRIVATE_EDITOR_TEXT"));
    BackgroundShells::global().remove_finished(host.session_id);
    provider.shutdown();
}

#[tokio::test]
async fn native_queue_status_follows_live_profiles_and_opens_only_the_private_review() {
    use crate::tui::mini::tests::measured_footer;
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for (profile, key) in [
        (r#"{}"#, "Ctrl+X Q"),
        (r#"{"leader":"f11"}"#, "F11 Q"),
        (r#"{"session.queued_prompts":"f5"}"#, "F5"),
        (r#"{"session.queued_prompts":"none"}"#, "/queue"),
        (r#"{"session.list":"<leader>q"}"#, "/queue"),
    ] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = Some(10);
        host.state.keymap = serde_json::from_str(profile).unwrap();
        let id = host.session_id;
        host.state.followups.begin(id, 31, false);
        host.state.composer.set_text("PRIVATE_QUEUED_DRAFT");
        host.state.queue_draft(id, 31);
        host.state.overlay = Overlay::Help;
        assert!(host.state.finish_followups(id, 31, true).is_none());
        host.state.close_overlay();
        let status = measured_footer(&host.state, 140);
        assert!(
            status.contains(&format!("1 paused  {key}")) && !status.contains("PRIVATE"),
            "{profile} {status:?}"
        );
        // A colliding profile deliberately assigns the old key to Sessions.
        let sessions = profile.contains("session.list");
        assert_eq!(status.contains("Ctrl+X Q sessions"), sessions);
        assert_eq!(
            status.matches("Ctrl+X Q").count(),
            usize::from(key == "Ctrl+X Q" || sessions)
        );
        assert_eq!(status.contains("1 paused  Ctrl+X Q"), key == "Ctrl+X Q");
        match key {
            "Ctrl+X Q" => workspace_shortcut(&mut host, 'q').await,
            "F11 Q" => {
                physical_key(&mut host, KeyCode::F(11), KeyModifiers::NONE).await;
                physical_key(&mut host, KeyCode::Char('q'), KeyModifiers::NONE).await;
            }
            "F5" => physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await,
            _ => submit_draft(&mut host, "/queue").await,
        }
        assert!(!measured_footer(&host.state, 140).contains("1 paused"));
        let review = display(&mut host, 120, 30);
        assert!(
            review.contains("Queued prompts") && review.contains("PRIVATE_QUEUED_DRAFT"),
            "{profile} {review}"
        );
        physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
        display(&mut host, 120, 24);
        assert!(host.state.overlay.is_none());
        assert!(measured_footer(&host.state, 140).contains("1 paused"));
        assert_eq!(waiting(&host), ["PRIVATE_QUEUED_DRAFT"]);
        assert!(!host.state.followups.running(id));
        assert!(host.active_job.is_none() && host.state.composer.is_empty());
        host.runtime.shutdown().await;
    }
}

#[tokio::test]
async fn queue_header_matches_live_review_keys_and_drops_restore_until_the_draft_clears() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let body = "first\nPRIVATE_QUEUED_BODY\nlast";
    const PALETTE: &str = "Ctrl+P → Review queued prompts";
    for mini in [None, Some(12)] {
        for (profile, key) in [
            (r#"{}"#, "Ctrl+X Q"),
            (r#"{"session.queued_prompts":"f5"}"#, "F5"),
            (r#"{"session.queued_prompts":"none"}"#, PALETTE),
            (r#"{"session.list":"<leader>q"}"#, PALETTE),
        ] {
            let mut host = test_host(&fixture).await;
            host.state.mini_replay = mini;
            host.state.keymap = serde_json::from_str(profile).unwrap();
            prepare_queue_job(&mut host);
            host.state.composer.insert_paste(body);
            ctrl_key(&mut host, 'q').await;
            let empty = display(&mut host, 120, 28);
            let empty_key = if key == PALETTE { "/queue" } else { key };
            assert!(
                empty.contains(&format!(
                    "1 queued · {empty_key} edit · Ctrl+K restore · [Pasted 3 lines]"
                )),
                "{profile} {empty}"
            );
            assert!(!empty.contains("PRIVATE_QUEUED_BODY"));

            host_type(&mut host, "still editing").await;
            physical_key(&mut host, KeyCode::Left, KeyModifiers::NONE).await;
            let cursor = host.state.composer.cursor();
            let occupied = display(&mut host, 120, 28);
            let action = if key == PALETTE {
                key.to_owned()
            } else {
                format!("{key} edit")
            };
            assert!(
                occupied.contains(&format!("1 queued · {action} · [Pasted 3 lines]")),
                "{profile} {occupied}"
            );
            assert!(!occupied.contains("/queue edit") && !occupied.contains("Ctrl+K restore"));
            assert!(!occupied.contains("PRIVATE_QUEUED_BODY"));

            // Ctrl+K can only pause this queue while the existing draft owns the field.
            ctrl_key(&mut host, 'k').await;
            assert!(!host.state.followups.running(host.session_id));
            assert_eq!(host.state.composer.text(), "still editing");
            assert_eq!(host.state.composer.cursor(), cursor);
            let paused = display(&mut host, 120, 28);
            assert!(paused.contains(&format!("1 paused · {action} · ")));
            match key {
                "Ctrl+X Q" => workspace_shortcut(&mut host, 'q').await,
                "F5" => physical_key(&mut host, KeyCode::F(5), KeyModifiers::NONE).await,
                _ => {
                    ctrl_key(&mut host, 'p').await;
                    host_type(&mut host, "Review queued prompts").await;
                    assert!(display(&mut host, 120, 28).contains("Review queued prompts"));
                    physical_key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
                }
            }
            let review = display(&mut host, 120, 28);
            assert!(review.contains("Queued prompts") && review.contains("[Pasted 3 lines]"));
            assert!(!review.contains("PRIVATE_QUEUED_BODY"));
            physical_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
            display(&mut host, 120, 28);
            assert_eq!(host.state.composer.text(), "still editing");
            assert_eq!(host.state.composer.cursor(), cursor);
            assert_eq!(waiting(&host), [body]);
            host.state.composer.clear();
            let cleared = display(&mut host, 120, 28);
            assert!(cleared.contains(&format!("1 paused · {empty_key} edit · Ctrl+K restore")));
            ctrl_key(&mut host, 'k').await;
            assert_eq!(host.state.composer.text(), body);
            assert!(waiting(&host).is_empty());
            assert!(!display(&mut host, 120, 28).contains("PRIVATE_QUEUED_BODY"));
            host.runtime.shutdown().await;
        }
    }
}

#[tokio::test]
async fn queue_header_excludes_stale_commands_and_conflicting_targets_even_at_narrow_widths() {
    use crate::tui::completions::{BuiltinCommand, SlashCommandKind};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    fixture.write_workspace_file("held.pdf", "%PDF-1.7\nlocal\n%%EOF");
    for mini in [None, Some(12)] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini;
        host.state.keymap = serde_json::from_str(r#"{"session.queued_prompts":"none"}"#).unwrap();
        prepare_queue_job(&mut host);
        queue_text(&mut host, "pending").await;
        let id = host.session_id;
        assert!(display(&mut host, 120, 28).contains("/queue edit · Ctrl+K restore"));
        host.state.keymap = serde_json::from_str(r#"{"session.queued_prompts":"ctrl+k"}"#).unwrap();
        let rebound = display(&mut host, 120, 28);
        assert!(rebound.contains("1 queued · Ctrl+K edit · pending"));
        assert!(!rebound.contains("Ctrl+K restore"));
        host.state.keymap = serde_json::from_str(r#"{"session.queued_prompts":"none"}"#).unwrap();
        let mut shadow = host
            .state
            .commands
            .iter()
            .find(|c| c.name == "queue")
            .unwrap()
            .clone();
        shadow.kind = SlashCommandKind::Custom;
        host.state.commands.push(shadow);
        let ambiguous = display(&mut host, 120, 28);
        assert!(ambiguous.contains("1 queued · Ctrl+P → Review queued prompts · Ctrl+K restore"));
        assert!(!ambiguous.contains("/queue edit"));
        host.state
            .pending_files
            .append(&fixture.workspace.join("held.pdf"))
            .unwrap();
        let batch = host.state.pending_files.batch_id();
        for width in [46, 52, 64, 80, 120] {
            let screen = display(&mut host, width, 28);
            assert!(!screen.contains("Ctrl+K restore") && !screen.contains("/queue edit"));
            let expected = if width < 50 {
                "1 queued · pending"
            } else {
                "1 queued · Ctrl+P → Review queued prompts · "
            };
            assert!(screen.contains(expected), "{mini:?} {width} {screen}");
        }
        host.state
            .commands
            .retain(|c| c.kind != SlashCommandKind::Builtin(BuiltinCommand::Queue));
        assert!(host.state.queue_review_hint(id).is_none());
        assert!(display(&mut host, 120, 28).contains("1 queued · pending"));
        host.state.session_id = Some(Uuid::new_v4());
        assert!(!display(&mut host, 120, 28).contains("1 queued · "));
        host.state.session_id = Some(id);
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert_eq!(waiting(&host), ["pending"]);
        assert!(host.state.followups.running(id));
        host.runtime.shutdown().await;
    }
}
