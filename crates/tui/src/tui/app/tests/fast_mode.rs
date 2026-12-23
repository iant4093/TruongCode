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
    disabled: AtomicBool,
}

impl RecordingProvider {
    fn respond(&self, fast: bool) -> ProviderStream {
        self.tiers.lock().unwrap().push(fast);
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
    async fn stream(&self, _: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        Ok(self.respond(false))
    }
    async fn stream_fast(
        &self,
        request: CompletionRequest,
    ) -> Result<ProviderStream, ProviderError> {
        assert!(self.supports_fast_mode(&request.model_id));
        Ok(self.respond(true))
    }
}

async fn fast_host(fixture: &TuiFixture) -> (Host, Arc<RecordingProvider>) {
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
