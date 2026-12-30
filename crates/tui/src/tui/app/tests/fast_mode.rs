//! No paid requests. The test runtime and every fallback adapter are built
//! against localhost. Eligibility metadata is supplied only after construction
//! and direct turns are handled by this in-memory provider.
use super::*;
use opencode_core::{
    CompletionRequest, Provider, ProviderError, ProviderStream, StreamChunk, TokenUsage,
};
use std::sync::atomic::{AtomicBool, Ordering};

const MODEL: &str = "claude-opus-5-5";

#[derive(Default)]
struct RecordingProvider {
    tiers: Mutex<Vec<bool>>,
    skill_descriptions: Mutex<Vec<String>>,
    worker_descriptions: Mutex<Vec<String>>,
    disabled: AtomicBool,
}

impl RecordingProvider {
    fn respond(&self, fast: bool, request: CompletionRequest) -> ProviderStream {
        self.tiers.lock().unwrap().push(fast);
        if let Some(worker) = request.tools.iter().find(|tool| tool.name == "subagent") {
            self.worker_descriptions
                .lock()
                .unwrap()
                .push(worker.description.clone());
        }
        if let Some(skill) = request.tools.into_iter().find(|tool| tool.name == "skill") {
            self.skill_descriptions
                .lock()
                .unwrap()
                .push(skill.description);
        }
        Box::pin(futures::stream::iter([
            Ok(StreamChunk::TextDelta("answered".to_owned())),
            Ok(StreamChunk::Usage(TokenUsage {
                input_tokens: 100,
                ..Default::default()
            })),
            Ok(StreamChunk::Done {
                stop_reason: "end_turn".to_owned(),
            }),
        ]))
    }
}

#[async_trait::async_trait]
impl Provider for RecordingProvider {
    fn name(&self) -> &str {
        "anthropic"
    }
    fn supports_fast_mode(&self, model: &str) -> bool {
        model == MODEL && !self.disabled.load(Ordering::SeqCst)
    }
    async fn stream(&self, request: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        Ok(self.respond(false, request))
    }
    async fn stream_fast(
        &self,
        request: CompletionRequest,
    ) -> Result<ProviderStream, ProviderError> {
        assert!(self.supports_fast_mode(&request.model_id));
        Ok(self.respond(true, request))
    }
}

async fn fast_host(fixture: &TuiFixture) -> (Host, Arc<RecordingProvider>) {
    mock_host(fixture, false).await
}

async fn mock_host(fixture: &TuiFixture, audio: bool) -> (Host, Arc<RecordingProvider>) {
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let catalog = std::fs::read_to_string(path)
        .unwrap()
        .replace("test-model", MODEL);
    std::fs::write(path, catalog).unwrap();
    fixture.write_workspace_file(
        "opencode.toml",
        &fixture
            .read_workspace_file("opencode.toml")
            .replace("test-model", MODEL),
    );
    let mut runtime = Runtime::build(fixture.options().runtime_options())
        .await
        .unwrap();
    let provider = Arc::new(RecordingProvider::default());
    runtime.provider = provider.clone();
    for custom in &mut runtime.custom_agents {
        custom.provider = provider.clone();
    }
    runtime.loaded.catalog.providers[0].base_url = "https://api.anthropic.com".to_owned();
    if audio {
        // Only this in-memory provider accepts the synthetic recording.
        runtime.model.input_media.get_or_insert_default().recordings =
            Some(opencode_core::RecordingInput::Audio);
        for model in &mut runtime.loaded.catalog.models {
            if model.id == runtime.model.id {
                model.input_media = runtime.model.input_media.clone();
            }
        }
    }
    let mut host = Host::new(runtime, fixture.options()).unwrap();
    host.rename_session(host.session_id, "fast fixture".into());
    (host, provider)
}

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

async fn approve(host: &mut Host) {
    host_key(host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
}

#[tokio::test]
async fn fast_and_recording_file_skill_collisions_keep_only_typed_mentions() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for id in ["chosen", "typed"] {
        fixture.write_workspace_file(
            &format!(".opencode/skills/{id}/SKILL.md"),
            "---\ndescription: test\ndisable-model-invocation: true\n---\nPRIVATE_BODY",
        );
    }
    let (mut host, provider) = mock_host(&fixture, true).await;
    std::fs::write(
        fixture.workspace.join("mock.wav"),
        crate::cli::attachments::recording_fixture::WAVE,
    )
    .unwrap();
    for route in ["shortcut", "slash", "recording"] {
        if route == "recording" {
            submit_draft(&mut host, "/attach mock.wav").await;
            assert!(host.state.pending_files.has_recordings());
        }
        let prefix = if route == "slash" {
            "/fast\u{3000}  apply "
        } else {
            "apply "
        };
        host.state.composer.set_text(&format!("{prefix}@cho"));
        host.state
            .insert_workspace_file("cho", 0, prefix.chars().count(), "@chosen");
        host.state.composer.insert_str("and @typed please");
        if route == "shortcut" {
            workspace_shortcut(&mut host, 'f').await;
        } else {
            host_key_plain(&mut host, KeyCode::Enter).await;
        }
        if route != "recording" {
            assert!(display(&mut host, 110, 26).contains("Fast mode"));
            approve(&mut host).await;
        }
        assert!(host.state.busy, "{}", rendered_screen(&host.state));
        next_turn(&mut host).await;
        let rows = host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap();
        let mut expected = opencode_storage::history::RewindWindow::default();
        expected.include(&rows);
        assert_eq!(host.state.rewind_window, expected, "{route}");
        assert!(host.state.prompt_rows.is_empty() && host.state.prompt_times.is_empty());
    }
    assert_eq!(*provider.tiers.lock().unwrap(), [true, true, false]);
    let descriptions = provider.skill_descriptions.lock().unwrap();
    assert_eq!(descriptions.len(), 3);
    assert!(
        descriptions
            .iter()
            .all(|text| text.ends_with("The current user message mentions typed.")),
        "{descriptions:?}"
    );
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn fast_escape_keeps_picked_workers_and_files_distinct_from_typed_skills() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for id in ["general", "badge", "chosen", "typed"] {
        fixture.write_workspace_file(
            &format!(".opencode/skills/{id}/SKILL.md"),
            "---\ndescription: sample\ndisable-model-invocation: true\n---\nPRIVATE_SKILL_BODY",
        );
    }
    let (mut host, provider) = fast_host(&fixture).await;
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(100);
        let lead = "東京 🦊 ";
        host.state.composer.set_text(&format!("{lead}@gen"));
        host.state
            .composer
            .insert_worker_name(lead.chars().count(), "general")
            .unwrap();
        let prefix = "/FaSt\u{3000}";
        host.state.composer.replace_token(0, 0, prefix);
        for path in ["@chosen", "notes/東京 α @badge suffix"] {
            let end = host.state.composer.chars().len();
            host.state.composer.replace_token(end, end, "@ch");
            host.state.insert_workspace_file("ch", 0, end, path);
        }
        host.state.composer.insert_str("and @typed please");
        let body = "東京 🦊 @general @chosen notes/東京 α @badge suffix and @typed please";
        let command = format!("{prefix}{body}");
        assert_eq!(host.state.composer.text(), command);
        host_key_plain(&mut host, KeyCode::Left).await;
        let cursor = host.state.composer.cursor();
        let old = host.state.composer.projection_revision();
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(host.state.picker_barrier);
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(!host.state.busy && host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), body);
        assert_eq!(host.state.composer.cursor(), body.chars().count() - 1);
        assert!(!old.ptr_eq(&host.state.composer.projection_revision()));
        host.state.composer.undo_edit(false);
        assert_eq!(host.state.composer.text(), command);
        assert_eq!(host.state.composer.cursor(), cursor);
        host.state.composer.undo_edit(true);
        assert_eq!(host.state.composer.text(), body);
        assert_eq!(host.state.composer.cursor(), body.chars().count() - 1);
        assert!(display(&mut host, 120, 28).contains("@general"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.state.busy);
        next_turn(&mut host).await;
    }
    assert_eq!(*provider.tiers.lock().unwrap(), [false, false]);
    let skills = provider.skill_descriptions.lock().unwrap();
    let workers = provider.worker_descriptions.lock().unwrap();
    assert_eq!((skills.len(), workers.len()), (2, 2));
    assert!(skills
        .iter()
        .all(|s| s.ends_with("The current user message mentions typed.")
            && !s.contains("PRIVATE_SKILL_BODY")));
    assert!(workers
        .iter()
        .all(|s| s.contains("Worker references in the initial prompt: @general.")));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn fast_escape_preserves_paste_boundaries_and_protected_command_origins() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let (mut host, provider) = fast_host(&fixture).await;
    let block = "  界e\u{301}\nPRIVATE_MIDDLE\nlast   ";
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(100);
        for prefix in ["/fast ", "/fast", ""] {
            let command = format!("/fast {block}");
            host.state.composer.set_text(prefix);
            host.handle_terminal_event(Event::Paste(command[prefix.len()..].to_owned()))
                .await;
            assert_eq!(host.state.composer.text(), command);
            host_key_plain(&mut host, KeyCode::Esc).await;
            host_key_plain(&mut host, KeyCode::Enter).await;
            assert_eq!(host.state.composer.text(), block);
            assert!(!host.state.composer.plain_queue_input());
            let screen = display(&mut host, 100, 24);
            assert!(screen.contains("[Pasted 3 lines]") && !screen.contains("PRIVATE_MIDDLE"));
            host.state.composer.undo_edit(false);
            assert_eq!(host.state.composer.text(), command);
            host.state.composer.undo_edit(true);
            assert_eq!(host.state.composer.take_prompt().as_deref(), Some(block));
        }
        host.state.composer.set_text("/fast /agent build");
        host.state.composer.mark_clipboard_command();
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(display(&mut host, 90, 24).contains("/agent build"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.clipboard_command());
        assert_eq!(host.state.composer.text(), "/agent build");
        assert!(!host.state.busy && host.state.overlay.is_none());
        host.state.composer.set_external_prompt("/fast pending");
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "pending");
        assert!(!host.state.composer.can_insert_mention());
        host.state.composer.clear();
    }
    assert!(provider.tiers.lock().unwrap().is_empty());
}

#[tokio::test]
async fn fast_escape_keeps_attachment_positions_without_resurrecting_a_review() {
    fn check_labels(host: &mut Host, expected: &str) {
        // display() includes the empty continuation cell of wide glyphs.
        let frame = display(host, 100, 24);
        assert!(frame.contains(&expected.replace('界', "界 ")), "{frame}");
        let layout = host.state.editor_layout(host.state.composer_width);
        assert_eq!(layout.preview.chars.iter().collect::<String>(), expected);
    }
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let (mut host, provider) = fast_host(&fixture).await;
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(100);
        for name in ["first.pdf", "second.pdf"] {
            fixture.write_workspace_file(name, "%PDF-1.7\nsynthetic\n%%EOF");
            submit_draft(&mut host, &format!("/attach {name}")).await;
            std::fs::remove_file(fixture.workspace.join(name)).unwrap();
        }
        let batch = host.state.pending_files.batch_id();
        type_into(&mut host.state, "界e\u{301}");
        let original = "[PDF 1][PDF 2]界e\u{301}";
        check_labels(&mut host, original);
        workspace_shortcut(&mut host, 'f').await;
        let Overlay::Fast(review) = &host.state.overlay else {
            panic!("no review")
        };
        let id = review.id;
        assert!(display(&mut host, 100, 24).contains("Fast mode"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        display(&mut host, 100, 24);
        host_key_plain(&mut host, KeyCode::Home).await;
        type_into(&mut host.state, "/fast ");
        let start = "/fast ".len();
        host.state.composer.point_at_attachment(start, (start, 1));
        host_key_plain(&mut host, KeyCode::Esc).await;
        host.execute_effect(Effect::ConfirmFast(id)).await;
        check_labels(&mut host, original);
        assert_eq!(host.state.composer.cursor(), 0);
        assert_eq!(host.state.composer.attachment_right(), 1);
        type_into(&mut host.state, "X");
        check_labels(&mut host, "[PDF 1]X[PDF 2]界e\u{301}");
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert_eq!(host.state.pending_files.iter().len(), 2);
        assert!(host.state.overlay.is_none() && !host.state.busy);
        host.state.composer.clear();
        host.state.pending_files = Default::default();
    }
    assert!(provider.tiers.lock().unwrap().is_empty());
}

#[tokio::test]
async fn fast_review_uses_visible_paste_labels_but_approves_the_exact_body_once() {
    let body = "  東京\nHIDDEN_LINE\nend   ";
    for mini in [false, true] {
        for slash in [false, true] {
            let fixture = TuiFixture::new("http://127.0.0.1:1");
            let (mut host, provider) = fast_host(&fixture).await;
            host.state.mini_replay = mini.then_some(100);
            let input = if slash {
                format!("/fast\u{3000}{body}")
            } else {
                body.to_owned()
            };
            host.handle_terminal_event(Event::Paste(input.clone()))
                .await;
            if slash {
                host_key_plain(&mut host, KeyCode::Enter).await;
            } else {
                assert!(display(&mut host, 104, 24).contains("[Pasted 3 lines]"));
                workspace_shortcut(&mut host, 'f').await;
            }
            approve(&mut host).await;
            assert!(provider.tiers.lock().unwrap().is_empty() && !host.state.busy);
            let screen = display(&mut host, 104, 24);
            assert!(
                screen.contains("Estimated 2× token cost") && screen.contains("› [Pasted 3 lines]")
            );
            assert!(!screen.contains("HIDDEN_LINE"));
            let Overlay::Fast(review) = &host.state.overlay else {
                panic!("missing review")
            };
            assert_eq!(review.draft, body);
            let effects = host.state.handle_key(
                KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
                Instant::now(),
            );
            let [Effect::ConfirmFast(old)] = effects.as_slice() else {
                panic!("missing approval")
            };
            host_key_plain(&mut host, KeyCode::Esc).await;
            assert_eq!(host.state.composer.text(), body);
            assert!(!host.state.can_edit_externally(false));
            assert!(display(&mut host, 104, 24).contains("[Pasted 3 lines]"));
            if slash {
                host.state.composer.undo_edit(false);
                assert_eq!(host.state.composer.text(), input);
                host_key_plain(&mut host, KeyCode::Enter).await;
            } else {
                workspace_shortcut(&mut host, 'f').await;
            }
            assert!(host.awaiting_confirmation_frame());
            host.execute_effect(Effect::ConfirmFast(*old)).await;
            approve(&mut host).await;
            assert!(!host.state.busy && provider.tiers.lock().unwrap().is_empty());
            let screen = display(&mut host, 104, 24);
            assert!(screen.contains("Send Fast") && !screen.contains("HIDDEN_LINE"));
            host.execute_effect(Effect::ConfirmFast(*old)).await;
            assert!(matches!(host.state.overlay, Overlay::Fast(_)) && !host.state.busy);
            approve(&mut host).await;
            assert!(host.state.busy);
            next_turn(&mut host).await;
            assert_eq!(*provider.tiers.lock().unwrap(), [true]);
            assert_eq!(host.state.composer.history(), [body]);
            let rows = host
                .runtime
                .repository
                .load_messages(host.session_id)
                .unwrap();
            assert_eq!(rows.len(), 2);
            assert!(
                matches!(rows[0].parts.as_slice(), [opencode_core::MessagePart::Text { text }] if text == body)
            );
        }
    }
}

#[tokio::test]
async fn fast_review_preserves_memory_only_and_external_restrictions_after_edits() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let (mut host, provider) = fast_host(&fixture).await;
        host.state.mini_replay = mini.then_some(100);
        for edited in [false, true] {
            let draft = &mut host.state.composer;
            draft.set_text("inspect ");
            draft.append_reference("src/main.rs\nIN_MEMORY_ONLY\n\n", 8, "src/main.rs");
            if edited {
                draft.replace_token(11, 12, "X");
            }
            let body = draft.text();
            draft.replace_token(0, 0, "/fast ");
            assert!(!host.state.can_edit_externally(false));
            host_key_plain(&mut host, KeyCode::Enter).await;
            assert!(display(&mut host, 104, 24).contains("Send Fast"));
            host_key_plain(&mut host, KeyCode::Esc).await;
            host.state.composer.insert_char('x');
            host.state.composer.undo_edit(false);
            assert_eq!(host.state.composer.text(), body);
            assert!(
                !host.state.can_edit_externally(false) && !host.state.composer.can_clear_prompt()
            );
            let previous = host.state.stash_len();
            host.state.stash_draft();
            assert_eq!(host.state.stash_len(), previous + 1);
            assert!(host.state.memory_candidate(0).is_none());
        }
        host.state.composer.set_external_prompt("/fast external");
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(display(&mut host, 104, 24).contains("Send Fast"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "external");
        assert!(!host.state.composer.can_clear_prompt());
        let mut draft = host.state.composer.clone();
        assert!(!draft.take_accepted_steer(draft.text()).portable());
        assert!(provider.tiers.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn fast_slash_review_retains_ordered_document_labels_and_the_caret() {
    for mini in [false, true] {
        let fixture = TuiFixture::new("http://127.0.0.1:1");
        let (mut host, provider) = fast_host(&fixture).await;
        host.state.mini_replay = mini.then_some(100);
        let names = ["first.pdf", "second.pdf"];
        for name in names {
            fixture.write_workspace_file(name, "%PDF-1.7\nPRIVATE_PAYLOAD\n%%EOF");
            submit_draft(&mut host, &format!("/attach {name}")).await;
            std::fs::remove_file(fixture.workspace.join(name)).unwrap();
        }
        let batch = host.state.pending_files.batch_id();
        type_into(&mut host.state, "label");
        display(&mut host, 104, 24);
        host_key_plain(&mut host, KeyCode::Home).await;
        host_key_plain(&mut host, KeyCode::Right).await;
        type_into(&mut host.state, "/fast ");
        host_key_plain(&mut host, KeyCode::Enter).await;
        let screen = display(&mut host, 104, 24);
        assert!(
            screen.contains("Send Fast")
                && screen.contains("2 files")
                && !screen.contains("PRIVATE_PAYLOAD")
        );
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.pending_files.batch_id(), batch);
        assert!(display(&mut host, 104, 24).contains("[PDF 1][PDF 2]label"));
        type_into(&mut host.state, "X");
        assert!(display(&mut host, 104, 24).contains("[PDF 1]X[PDF 2]label"));
        host.state.composer.undo_edit(false);
        host.state.composer.undo_edit(false);
        assert_eq!(host.state.composer.text(), "/fast label");
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(display(&mut host, 104, 24).contains("Send Fast"));
        approve(&mut host).await;
        next_turn(&mut host).await;
        assert_eq!(*provider.tiers.lock().unwrap(), [true]);
        let rows = host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap();
        let delivered: Vec<_> = rows[0]
            .parts
            .iter()
            .filter_map(|part| match part {
                opencode_core::MessagePart::Document { name, .. } => name.as_deref(),
                _ => None,
            })
            .collect();
        assert_eq!(delivered, names);
    }
}

#[tokio::test]
async fn fast_unavailable_clipboard_and_blank_inputs_never_send_or_replace_the_body() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let (mut host, provider) = fast_host(&fixture).await;
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(100);
        for command in ["/fast    \n  \n  ", "/fast   text\nprivate\nlast   "] {
            let disabled = !command[5..].trim().is_empty();
            provider.disabled.store(disabled, Ordering::SeqCst);
            host.state.composer.clear();
            host.handle_terminal_event(Event::Paste(command.to_owned()))
                .await;
            host_key_plain(&mut host, KeyCode::Enter).await;
            assert_eq!(host.state.composer.text(), command);
            assert!(!host.state.busy && host.state.overlay.is_none());
            host_key_plain(&mut host, KeyCode::Esc).await;
            assert_eq!(host.state.composer.text(), &command[6..]);
            assert!(display(&mut host, 104, 24).contains("[Pasted 3 lines]"));
        }
        provider.disabled.store(false, Ordering::SeqCst);
        host.state.composer.set_text("/fast held text");
        host.state.composer.mark_clipboard_command();
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.clipboard_command());
        assert_eq!(host.state.composer.text(), "/fast held text");
        assert!(!host.state.busy && host.state.overlay.is_none());
    }
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
    assert!(provider.tiers.lock().unwrap().is_empty());
}

#[tokio::test]
async fn fast_focus_and_resize_require_a_new_focused_price_review() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let (mut host, provider) = fast_host(&fixture).await;
    let key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(100);
        host.state.composer.set_text("leave me unsent");
        workspace_shortcut(&mut host, 'f').await;
        for interruption in [
            Event::Resize(42, 10),
            Event::Resize(80, 16),
            Event::FocusLost,
            Event::FocusGained,
            Event::Paste("y\r".into()),
        ] {
            assert!(display(&mut host, 80, 16).contains("Estimated 2× token cost"));
            assert!(!host.awaiting_confirmation_frame());
            assert!(host.drain_before_redraw());
            host.handle_terminal_event(interruption.clone()).await;
            assert!(
                host.state.handle_key(key, Instant::now()).is_empty(),
                "{interruption:?}"
            );
            assert!(host.awaiting_confirmation_frame());
            if interruption == Event::FocusLost {
                display(&mut host, 80, 16);
                assert!(host.state.handle_key(key, Instant::now()).is_empty());
                host.handle_terminal_event(Event::FocusGained).await;
                assert!(host.state.handle_key(key, Instant::now()).is_empty());
            }
            assert!(display(&mut host, 55, 16).contains("Enlarge"));
            assert!(host.state.handle_key(key, Instant::now()).is_empty());
            assert_eq!(host.state.composer.text(), "leave me unsent");
        }
        host_key_plain(&mut host, KeyCode::Esc).await;
        display(&mut host, 80, 16);
        assert!(!host.drain_before_redraw());
    }
    assert!(provider.tiers.lock().unwrap().is_empty());
    assert!(host.state.composer.history().is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn fast_approval_belongs_to_one_press_and_the_exact_uninterrupted_frame() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let (mut host, provider) = fast_host(&fixture).await;
    let key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    host.state.composer.set_text("confirm once");
    workspace_shortcut(&mut host, 'f').await;
    for cause in ["repaint", "paste", "focus", "late resize"] {
        assert!(display(&mut host, 80, 16).contains("Send Fast"));
        let Overlay::Fast(review) = &host.state.overlay else {
            panic!()
        };
        let unclaimed = review.id;
        host.execute_effect(Effect::ConfirmFast(unclaimed)).await;
        assert!(!host.state.busy && matches!(host.state.overlay, Overlay::Fast(_)));
        let effects = host.state.handle_key(key, Instant::now());
        let [Effect::ConfirmFast(ticket)] = effects.as_slice() else {
            panic!()
        };
        assert_ne!(*ticket, unclaimed);
        assert!(host.state.handle_key(key, Instant::now()).is_empty());
        match cause {
            "repaint" => {
                display(&mut host, 80, 16);
            }
            "paste" => host.state.handle_paste("\u{19}"),
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "late resize" => {
                let Overlay::Fast(review) = &mut host.state.overlay else {
                    panic!()
                };
                assert!(review.check_screen(ratatui::layout::Size::new(80, 15)));
            }
            _ => unreachable!(),
        }
        host.execute_effect(Effect::ConfirmFast(*ticket)).await;
        assert!(
            !host.state.busy && matches!(host.state.overlay, Overlay::Fast(_)),
            "{cause}"
        );
        assert_eq!(host.state.composer.text(), "confirm once");
        assert!(provider.tiers.lock().unwrap().is_empty());
    }
    assert!(display(&mut host, 56, 12).contains("Send Fast"));
    host.handle_terminal_event(Event::Key(key)).await;
    assert!(host.state.busy && host.state.overlay.is_none());
    next_turn(&mut host).await;
    assert_eq!(*provider.tiers.lock().unwrap(), [true]);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn fast_paint_requires_visible_route_and_unchanged_draft_in_the_chat_pane() {
    use crate::tui::terminal_pane::Panel;
    use ratatui::layout::Size;
    let endpoint = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let (mut host, provider) = fast_host(&fixture).await;
        host.state.mini_replay = mini.then_some(4);
        host.state.composer.set_text("never send this");
        workspace_shortcut(&mut host, 'f').await;
        // A long synthetic route label exercises actual line fitting
        // independently of the current provider allowlist.
        let Overlay::Fast(review) = &mut host.state.overlay else {
            panic!()
        };
        review.scope.model.provider = "p".repeat(44);
        assert!(display(&mut host, 112, 16).contains("Send Fast"));
        let (panel, _receiver) = Panel::docked_fixture();
        host.state.terminals = panel;
        let split = display(&mut host, 112, 16);
        assert!(
            split.contains("Enlarge") && !split.contains("Send Fast"),
            "{split}"
        );
        approve(&mut host).await;
        assert!(display(&mut host, 150, 16).contains("Send Fast"));
        let Overlay::Fast(review) = &mut host.state.overlay else {
            panic!()
        };
        assert!(!review.check_screen(Size::new(150, 16)));
        assert!(review.check_screen(Size::new(75, 16)));
        assert!(host.state.terminals.shutdown().await);

        host.state.composer.set_text("other");
        host.state.composer.set_text("never send this");
        assert!(!display(&mut host, 80, 16).contains("Send Fast"));
        approve(&mut host).await;
        assert!(matches!(host.state.overlay, Overlay::Fast(_)));
        host_key_plain(&mut host, KeyCode::Esc).await;
        workspace_shortcut(&mut host, 'f').await;
        assert!(display(&mut host, 80, 16).contains("Send Fast"));
        host.state.transcript_epoch += 1;
        approve(&mut host).await;
        assert!(host.state.overlay.is_none() && !host.state.busy);
        assert_eq!(host.state.composer.text(), "never send this");
        assert!(provider.tiers.lock().unwrap().is_empty());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn fast_approval_cannot_cross_a_transient_question_or_masked_field() {
    use opencode_core::permission::{PermissionAction, PermissionRequest};
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let (mut host, provider) = fast_host(&fixture).await;
    host.state.composer.set_text("pending");
    workspace_shortcut(&mut host, 'f').await;
    for prompt in ["permission", "masked", "question"] {
        assert!(display(&mut host, 80, 16).contains("Send Fast"));
        let key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
        let effects = host.state.handle_key(key, Instant::now());
        let [Effect::ConfirmFast(ticket)] = effects.as_slice() else {
            panic!()
        };
        let session_id = host.session_id;
        let id = Uuid::new_v4();
        match prompt {
            "permission" => {
                host.state.present_permission(PermissionRequest {
                    id,
                    session_id,
                    action: PermissionAction::Read,
                    target: "file".into(),
                    description: None,
                });
                let y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
                assert!(host.state.handle_key(y, Instant::now()).is_empty());
                host.state.apply_event(&AgentEvent::PermissionResolved {
                    request_id: id,
                    decision: PermissionDecision::Deny,
                });
            }
            "masked" => {
                host.state.present_secret_request(PendingSecretRequest {
                    id,
                    session_id,
                    call_id: "fixture".into(),
                    name: "TEST_VALUE".into(),
                    created_at: 1,
                    reason: None,
                    scope: EnvSecretScope::Project,
                });
                host.state.handle_paste("masked input");
                assert_eq!(
                    host.state.pending_secret.as_ref().unwrap().value,
                    "masked input"
                );
                let screen = display(&mut host, 80, 16);
                assert!(!screen.contains("masked input") && !screen.contains("Send Fast"));
                host.state.clear_secret_requests();
            }
            "question" => {
                host.state.present_question(PendingQuestion {
                    id,
                    session_id,
                    call_id: "fixture".into(),
                    created_at: 1,
                    mcp: None,
                    questions: vec![crate::questions::QuestionPrompt {
                        question: "Which?".into(),
                        header: None,
                        options: Vec::new(),
                        multiple: false,
                        custom: true,
                    }],
                });
                host.state.clear_questions();
            }
            _ => unreachable!(),
        }
        host.execute_effect(Effect::ConfirmFast(*ticket)).await;
        approve(&mut host).await;
        assert!(matches!(host.state.overlay, Overlay::Fast(_)), "{prompt}");
        assert!(host.awaiting_confirmation_frame());
        assert_eq!(host.state.composer.text(), "pending");
    }
    assert!(provider.tiers.lock().unwrap().is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn only_rendered_confirmation_can_send_once_and_followups_are_standard() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let (mut host, provider) = fast_host(&fixture).await;
    fixture.write_workspace_file("notes.pdf", "%PDF-1.7\nencoded-private-data\n%%EOF");
    submit_draft(&mut host, "/attach notes.pdf").await;
    submit_draft(&mut host, "/fast explain this").await;
    let Overlay::Fast(review) = &host.state.overlay else {
        panic!("{}", rendered_screen(&host.state))
    };
    let first = review.id;
    assert!(!format!("{review:?}").contains("explain this"));
    assert_eq!(host.state.composer.text(), "explain this");
    assert!(host.state.composer.history().is_empty() && host.state.has_files());
    assert!(host.awaiting_confirmation_frame());
    approve(&mut host).await;
    assert!(display(&mut host, 42, 10).contains("Enlarge"));
    assert!(host.awaiting_confirmation_frame());
    approve(&mut host).await;
    let screen = display(&mut host, 98, 24);
    assert!(!host.awaiting_confirmation_frame());
    for label in [
        "Fast mode",
        "Estimated 2× token cost",
        "anthropic",
        MODEL,
        "explain this",
        "Ctrl+Y",
        "Keep draft",
    ] {
        assert!(screen.contains(label), "{screen}");
    }
    host.state.handle_paste("\u{19}y\r");
    host_key_plain(&mut host, KeyCode::Enter).await;
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    let repeated = KeyEvent::new_with_kind(
        KeyCode::Char('y'),
        KeyModifiers::CONTROL,
        crossterm::event::KeyEventKind::Repeat,
    );
    assert!(host.state.handle_key(repeated, Instant::now()).is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none() && host.state.has_files());
    assert_eq!(host.state.composer.text(), "explain this");
    assert!(provider.tiers.lock().unwrap().is_empty());
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
    workspace_shortcut(&mut host, 'f').await;
    display(&mut host, 98, 24);
    host.execute_effect(Effect::ConfirmFast(first)).await;
    let Overlay::Fast(review) = &host.state.overlay else {
        panic!("old confirmation changed the new review")
    };
    let second = review.id;
    approve(&mut host).await;
    assert!(host.state.busy && host.state.overlay.is_none());
    assert!(host.state.composer.is_empty() && !host.state.has_files());
    assert_eq!(host.state.composer.history(), ["explain this"]);
    host.execute_effect(Effect::ConfirmFast(second)).await;
    queue_text(&mut host, "ordinary follow-up").await;
    next_turn(&mut host).await;
    assert!(host.state.busy);
    assert!((host.state.tokens.cost_usd - 0.0002).abs() < 1e-10);
    next_turn(&mut host).await;
    assert!(!host.state.busy);
    assert!((host.state.tokens.cost_usd - 0.0003).abs() < 1e-10);
    submit_draft(&mut host, "another plain prompt").await;
    next_turn(&mut host).await;
    assert_eq!(*provider.tiers.lock().unwrap(), [true, false, false]);
    let messages = host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap();
    let mut expected = opencode_storage::history::RewindWindow::default();
    expected.include(&messages);
    assert_eq!(host.state.rewind_window, expected);
    let plain = messages[messages.len() - 2].id;
    assert_eq!(
        host.state.prompt_rows.values().copied().collect::<Vec<_>>(),
        [plain]
    );
    assert_eq!(
        host.state.prompt_times.keys().copied().collect::<Vec<_>>(),
        [plain]
    );
    assert!(messages[0]
        .parts
        .iter()
        .any(|p| matches!(p, MessagePart::Document { .. })));
    assert!(messages[0]
        .parts
        .iter()
        .any(|p| matches!(p,MessagePart::Text{text} if text=="explain this")));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn background_completion_expires_review_without_sending_the_pending_draft() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let (mut host, provider) = fast_host(&fixture).await;
    host.state.composer.set_text("private unsent words");
    workspace_shortcut(&mut host, 'f').await;
    display(&mut host, 88, 24);
    let Overlay::Fast(review) = &host.state.overlay else {
        panic!("missing Fast review")
    };
    let pending = review.id;
    finish_shell(&host, "background output", false);
    let wake = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(wake, Background::ShellCompleted { .. }));
    host.handle_background(wake).await;
    assert!(host.state.overlay.is_none() && host.state.busy);
    next_turn(&mut host).await;
    host.execute_effect(Effect::ConfirmFast(pending)).await;
    assert_eq!(*provider.tiers.lock().unwrap(), [false]);
    assert_eq!(host.state.composer.text(), "private unsent words");
    assert!(host.state.composer.history().is_empty());
    assert!(host.runtime.repository.load_messages(host.session_id).unwrap().iter().all(|message| {
        !message.parts.iter().any(|part| matches!(part, MessagePart::Text {text} if text.contains("private unsent words")))
    }));
    BackgroundShells::global().remove_finished(host.session_id);
    endpoint.shutdown();
}

#[tokio::test]
async fn refuses_stale_scope_or_input_and_never_falls_back_to_an_ordinary_send() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_workspace_file("first.pdf", "%PDF-1.7\nfirst\n%%EOF");
    fixture.write_workspace_file("other.pdf", "%PDF-1.7\nother\n%%EOF");
    let (mut host, provider) = fast_host(&fixture).await;
    let session = host.session_id;
    let root = host.runtime.workspace_root.clone();
    let repo = host.runtime.repository.clone();
    for case in [
        "model",
        "agent",
        "session",
        "root",
        "mode",
        "saved model",
        "saved agent",
        "active job",
        "worker",
        "provider",
        "draft",
        "files",
        "disabled",
    ] {
        host.state.composer.set_text("review me");
        host.state
            .pending_files
            .append(&root.join("first.pdf"))
            .unwrap();
        workspace_shortcut(&mut host, 'f').await;
        assert!(display(&mut host, 80, 23).contains("Fast mode"), "{case}");
        match case {
            "model" => host.state.model_id = "other".into(),
            "agent" => host.state.active_agent = Some("other".into()),
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "root" => host.state.workspace_root = root.join("elsewhere"),
            "mode" => host.state.mode = AgentMode::Plan,
            "saved model" => {
                repo.update_session_model(session, "another".to_owned())
                    .unwrap();
            }
            "saved agent" => {
                repo.set_session_agent(session, Some("different")).unwrap();
            }
            "active job" => host.active_job = Some(4),
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "provider" => {
                host.runtime.loaded.catalog.providers[0].base_url = "https://gateway.invalid".into()
            }
            "draft" => host.state.composer.set_text("different text"),
            "files" => {
                host.state.pending_files.remove(0);
                host.state
                    .pending_files
                    .append(&root.join("other.pdf"))
                    .unwrap();
            }
            "disabled" => provider.disabled.store(true, Ordering::SeqCst),
            _ => unreachable!(),
        }
        approve(&mut host).await;
        assert!(host.state.overlay.is_none() && !host.state.busy, "{case}");
        assert!(
            host.state.has_files() && !host.state.composer.is_empty(),
            "{case}"
        );
        assert!(host.state.composer.history().is_empty(), "{case}");
        host.state.model_id = MODEL.to_owned();
        host.state.active_agent = None;
        host.state.session_id = Some(session);
        host.state.workspace_root = root.clone();
        host.state.mode = AgentMode::Build;
        host.active_job = None;
        host.state.worker_parent = None;
        host.state.pending_files = Default::default();
        repo.update_session_model(session, MODEL.to_owned())
            .unwrap();
        repo.set_session_agent(session, None).unwrap();
        host.runtime.loaded.catalog.providers[0].base_url = "https://api.anthropic.com".into();
        provider.disabled.store(false, Ordering::SeqCst);
    }
    assert!(provider.tiers.lock().unwrap().is_empty());
    assert!(repo.load_messages(session).unwrap().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn disabled_fallback_models_startup_and_nested_commands_never_enter_paid_review() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_project_agent(
        "fallback",
        "---\nmode: primary\nmodel: missing-model\ndescription: unavailable model\n---\nReview.",
    );
    let (mut host, provider) = fast_host(&fixture).await;
    host.submit_initial("/fast startup").await;
    assert_eq!(host.state.composer.text(), "/fast startup");
    assert!(host.state.overlay.is_none());
    host.state.composer.clear();
    submit_draft(&mut host, "/fast").await;
    assert_eq!(host.state.composer.text(), "/fast ");
    assert!(rendered_screen(&host.state).contains("review Fast"));
    host_type(&mut host, "draft").await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "draft");
    assert!(host.state.picker_barrier);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "draft");
    assert!(!host.state.busy && host.state.overlay.is_none());
    assert!(display(&mut host, 80, 16).contains("draft"));
    assert!(!host.state.picker_barrier);
    for command in [
        "/fast /agent build",
        "/fast !echo hello",
        "/fast /custom nested",
    ] {
        host.state.composer.clear();
        submit_draft(&mut host, command).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), command);
    }
    host.state.composer.set_text("normal draft");
    provider.disabled.store(true, Ordering::SeqCst);
    workspace_shortcut(&mut host, 'f').await;
    assert!(host.state.overlay.is_none());
    assert!(rendered_screen(&host.state).contains("Fast mode is unavailable"));
    provider.disabled.store(false, Ordering::SeqCst);
    host.switch_agent(Some("fallback".to_owned()));
    assert_eq!(host.active_agent.as_deref(), Some("fallback"));
    assert!(host.runner.supports_fast_mode());
    assert!(host.runtime.exact_primary_model("fallback").is_none());
    workspace_shortcut(&mut host, 'f').await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "normal draft");
    assert!(provider.tiers.lock().unwrap().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn existing_custom_fast_keeps_its_shortcut_and_runs_at_standard_speed() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_command(
        "fast",
        "---\ndescription: custom fast\n---\nCustom: $ARGUMENTS",
    );
    let (mut host, provider) = fast_host(&fixture).await;
    submit_draft(&mut host, "/fast example").await;
    next_turn(&mut host).await;
    assert_eq!(*provider.tiers.lock().unwrap(), [false]);
    host.state.composer.set_text("ordinary text");
    workspace_shortcut(&mut host, 'f').await;
    assert!(display(&mut host, 80, 24).contains("Fast mode"));
    host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), "ordinary text");
    assert!(host.state.overlay.is_none());
    assert_eq!(*provider.tiers.lock().unwrap(), [false]);
    endpoint.shutdown();
}
