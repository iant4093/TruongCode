//! New confirmations consume pending keys before the first eligible frame.
//! A declined or hidden review never prevents a cancellation.
use super::*;

mod overlap;
mod tool_resize;

fn paint(host: &mut Host) -> String {
    super::fork_picker::draw(host, 110, 30)
}

async fn confirm(host: &mut Host) {
    host_key(host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
}

#[tokio::test]
async fn sensitive_stages_wait_for_paint_and_keep_cancellation_immediate() {
    let endpoint = MockAnthropic::start().await;
    for (draft, title) in [
        ("/btw explain", "Review side question"),
        ("/goal explain", "Start goal"),
        ("/handoffs", "Terminal handoffs"),
    ] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host_type(&mut host, draft).await;
        assert!(!host.awaiting_confirmation_frame());
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.awaiting_confirmation_frame(), "{draft}");
        confirm(&mut host).await;
        assert!(paint(&mut host).contains(title));
        assert!(!host.awaiting_confirmation_frame());
        if draft == "/handoffs" {
            host_key_plain(&mut host, KeyCode::Enter).await;
        } else if draft.starts_with("/btw") {
            // Switching context creates a new billable review.
            host_key_plain(&mut host, KeyCode::Tab).await;
        } else {
            super::fork_picker::draw(&mut host, 42, 6);
        }
        assert!(host.awaiting_confirmation_frame(), "{draft}");
        confirm(&mut host).await;
        assert!(host.awaiting_confirmation_frame());
        if draft == "/handoffs" {
            let visible = paint(&mut host);
            assert!(visible.contains("Confirm terminal handoffs"));
            assert!(visible.contains("Ctrl+Y Turn on globally"));
        }
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(!host.awaiting_confirmation_frame());
        assert!(!host.state.overlay.is_modal());
        assert!(host.active_job.is_none());
        assert!(!fixture.paths.global_config.exists());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queued_removal_requires_a_new_frame_even_when_steering_is_disabled() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_queue_job(&mut host);
    queue_text(&mut host, "preserve this").await;
    workspace_shortcut(&mut host, 'q').await;
    assert!(paint(&mut host).contains("preserve this"));
    assert!(!host.awaiting_confirmation_frame());
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(host.awaiting_confirmation_frame());
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(host.awaiting_confirmation_frame());
    assert!(paint(&mut host).contains("Del again to remove"));
    assert!(!host.awaiting_confirmation_frame());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.queued().unwrap()[0], "preserve this");
    assert!(paint(&mut host).contains("preserve this"));
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(paint(&mut host).contains("Del again to remove"));
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(host.state.queued().is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

async fn terminal_key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

fn held(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new_with_kind(
        code,
        KeyModifiers::NONE,
        crossterm::event::KeyEventKind::Repeat,
    ))
}

#[tokio::test]
async fn session_pointer_waits_for_the_list_but_rename_and_delete_require_their_own_frames() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.restore_open_tabs();
    host.state.view.mouse_capture = true;
    let id = host.session_id;
    host.rename_session(id, "Pointer review".into());
    host.open_sessions();
    assert!(host.awaiting_confirmation_frame());
    assert!(paint(&mut host).contains("Pointer review"));
    assert!(host.state.tabs.picker.is_some());
    assert!(!host.awaiting_confirmation_frame());

    terminal_key(&mut host, KeyCode::F(2)).await;
    assert!(matches!(&host.state.overlay, Overlay::Sessions {
        action: crate::tui::sessions::SessionAction::Rename { session_id, .. }, ..
    } if *session_id == id));
    paint(&mut host);
    assert!(host.state.tabs.picker.is_none());
    assert!(!host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Esc).await;
    assert!(host.awaiting_confirmation_frame());
    paint(&mut host);
    assert!(host.state.tabs.picker.is_some());

    terminal_key(&mut host, KeyCode::Delete).await;
    assert!(host.awaiting_confirmation_frame());
    assert!(!host.state.delete_frame_current());
    assert!(paint(&mut host).contains("Permanent deletion"));
    assert!(host.state.tabs.picker.is_none());
    assert!(host.state.delete_frame_current());
    assert!(!host.awaiting_confirmation_frame());
    host.handle_terminal_event(Event::FocusLost).await;
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(host.runtime.repository.get_session(id).unwrap().is_some());
}

#[tokio::test]
async fn session_removal_credits_only_a_complete_current_frame_in_the_same_chat() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let repo = host.runtime.repository.clone();
    host.rename_session(session, "review exactly this".into());
    host.open_sessions();
    host.handle_terminal_event(held(KeyCode::Delete)).await;
    assert!(!host.state.reviewing_delete());
    terminal_key(&mut host, KeyCode::Delete).await;
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(repo.get_session(session).unwrap().is_some());
    assert!(super::fork_picker::draw(&mut host, 24, 8).contains("Resize for Enter"));
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Char('y')).await;
    assert!(repo.get_session(session).unwrap().is_some());
    let review = paint(&mut host);
    for label in [
        "Permanent deletion",
        "review exactly this",
        "Enter / y confirm",
        "Workspace files stay intact.",
    ] {
        assert!(review.contains(label), "{review}");
    }
    assert!(review.contains(&session.to_string()));
    assert!(!host.awaiting_confirmation_frame());
    host.handle_terminal_event(held(KeyCode::Enter)).await;
    host.handle_terminal_event(held(KeyCode::Char('y'))).await;
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('y'),
        KeyModifiers::CONTROL,
    )))
    .await;
    assert!(repo.get_session(session).unwrap().is_some());
    for event in [
        Event::Resize(99, 22),
        Event::FocusLost,
        Event::Paste("y\r".into()),
    ] {
        host.handle_terminal_event(event).await;
        assert!(host.awaiting_confirmation_frame());
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(repo.get_session(session).unwrap().is_some());
        assert!(paint(&mut host).contains("Enter / y confirm"));
        assert!(!host.awaiting_confirmation_frame());
    }
    terminal_key(&mut host, KeyCode::Char('n')).await;
    assert!(!host.state.reviewing_delete());
    terminal_key(&mut host, KeyCode::Delete).await;
    // Even without an intervening frame after cancellation, the old
    // confirmation cannot authorize a new one for the same selection.
    terminal_key(&mut host, KeyCode::Char('y')).await;
    assert!(repo.get_session(session).unwrap().is_some());
    terminal_key(&mut host, KeyCode::Esc).await;
    terminal_key(&mut host, KeyCode::Delete).await;
    paint(&mut host);
    host.state.transcript_epoch = host.state.transcript_epoch.wrapping_add(1);
    terminal_key(&mut host, KeyCode::Char('y')).await;
    assert!(repo.get_session(session).unwrap().is_some());
    paint(&mut host);
    repo.update_session_title(session, "changed elsewhere")
        .unwrap();
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(
        repo.get_session(session).unwrap().unwrap().title,
        "changed elsewhere"
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stash_removal_is_bound_to_the_shown_draft_and_live_workspace() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("keep this");
    terminal_key(&mut host, KeyCode::F(9)).await;
    terminal_key(&mut host, KeyCode::F(10)).await;
    terminal_key(&mut host, KeyCode::Delete).await;
    terminal_key(&mut host, KeyCode::Delete).await;
    assert_eq!(host.state.stash_len(), 1);
    assert!(super::fork_picker::draw(&mut host, 28, 8).contains("Enlarge to review"));
    terminal_key(&mut host, KeyCode::Delete).await;
    assert_eq!(host.state.stash_len(), 1);
    assert!(paint(&mut host).contains("Press Del or Ctrl+D again to remove"));
    assert!(host.state.delete_frame_current());
    host.handle_terminal_event(held(KeyCode::Delete)).await;
    assert_eq!(host.state.stash_len(), 1);
    // Replay the previous menu and paint after a new draft occupied
    // that index. Only the identity of the row distinguishes them.
    let receipt = host.state.painted_delete;
    let menu = host.state.overlay.clone();
    host.state.composer.set_text("newer");
    host.state.stash_draft();
    assert!(host.state.overlay.is_none());
    assert!(host.state.painted_delete.is_none());
    host.state.overlay = menu;
    host.state.painted_delete = receipt;
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Delete).await;
    assert_eq!(host.state.stash_len(), 2);
    let screen = paint(&mut host);
    assert!(screen.contains("newer") && screen.contains("keep this"));
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('d'),
        KeyModifiers::CONTROL,
    )))
    .await;
    assert_eq!(host.state.stash_len(), 1);
    assert!(paint(&mut host).contains("keep this"));
    terminal_key(&mut host, KeyCode::Delete).await;
    paint(&mut host);
    host.runtime
        .repository
        .delete_session(host.session_id)
        .unwrap();
    terminal_key(&mut host, KeyCode::Delete).await;
    assert_eq!(host.state.stash_len(), 1);
    terminal_key(&mut host, KeyCode::Esc).await;
    assert!(!host.state.reviewing_delete());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tool_grant_needs_the_current_unobscured_page_and_unchanged_request() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&f).await;
    host.state
        .present_permission(opencode_core::PermissionRequest {
            session_id: host.session_id,
            id: Uuid::new_v4(),
            action: opencode_core::PermissionAction::Read,
            target: "private/".repeat(500),
            description: None,
        });
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Char('a')).await;
    assert!(paint(&mut host).contains("permission required"));
    assert!(!host.awaiting_confirmation_frame());
    host.handle_terminal_event(held(KeyCode::Char('y'))).await;
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('a'),
        KeyModifiers::SUPER,
    )))
    .await;
    assert!(host.state.permission_view.unwrap().max > 0);
    terminal_key(&mut host, KeyCode::PageDown).await;
    assert!(host.state.permission_view.unwrap().offset > 0);
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Char('y')).await;
    assert!(paint(&mut host).contains("permission required"));
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('f'),
        KeyModifiers::CONTROL,
    )))
    .await;
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Char('a')).await;
    assert!(paint(&mut host).contains("Ctrl+F Restore"));
    for e in [
        Event::FocusLost,
        Event::FocusGained,
        Event::Paste("y".into()),
        Event::Resize(15, 6),
    ] {
        host.handle_terminal_event(e).await;
        assert!(host.awaiting_confirmation_frame());
        terminal_key(&mut host, KeyCode::Char('y')).await;
        assert!(paint(&mut host).contains("permission required"));
    }
    assert!(super::fork_picker::draw(&mut host, 15, 6).contains("Resize"));
    terminal_key(&mut host, KeyCode::Char('a')).await;
    assert!(paint(&mut host).contains("permission required"));
    host.state
        .pending_permission
        .as_mut()
        .unwrap()
        .request
        .target = "replaced".into();
    terminal_key(&mut host, KeyCode::Char('y')).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert!(paint(&mut host).contains("Permission changed"));
    terminal_key(&mut host, KeyCode::Char('n')).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .is_none_or(|modal| modal.answered == Some(PermissionDecision::Deny)));
    endpoint.shutdown();
}

#[tokio::test]
async fn secret_grant_requires_the_exact_destination_and_edit_after_a_full_frame() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&f).await;
    let name = "SYNTHETIC_REQUEST";
    let value = "synthetic-placeholder-".repeat(36);
    let _wait = host
        .secrets
        .ask(
            host.session_id,
            "test".into(),
            host.runtime.workspace_root.clone(),
            crate::secrets::validate_secret_request(name, Some("local fixture only"), None)
                .unwrap(),
        )
        .unwrap();
    pump_secret_events(&mut host);
    assert!(host.awaiting_confirmation_frame());
    host.handle_terminal_event(Event::Paste(value.clone()))
        .await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(stored_secret(&host, name).is_none());
    let page = paint(&mut host);
    assert!(
        page.contains(name)
            && page.contains("Enter save")
            && page.contains(&format!("{} chars", value.chars().count()))
    );
    assert!(!page.contains("synthetic-placeholder"));
    assert!(!host.awaiting_confirmation_frame());
    host.handle_terminal_event(held(KeyCode::Enter)).await;
    host.handle_terminal_event(held(KeyCode::Tab)).await;
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::CONTROL,
    )))
    .await;
    assert_eq!(
        host.state.pending_secret.as_ref().unwrap().scope,
        EnvSecretScope::Project
    );
    terminal_key(&mut host, KeyCode::Tab).await;
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(paint(&mut host).contains("requested: project"));
    assert!(secret_store_for(&host).list_global().unwrap().is_empty());
    terminal_key(&mut host, KeyCode::Tab).await;
    assert!(super::fork_picker::draw(&mut host, 39, 9).contains("Resize"));
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(paint(&mut host).contains("Enter save"));
    terminal_key(&mut host, KeyCode::Backspace).await;
    terminal_key(&mut host, KeyCode::Char('-')).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(stored_secret(&host, name).is_none());
    paint(&mut host);
    host.state.pending_secret.as_mut().unwrap().name = "CHANGED".into();
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(stored_secret(&host, name).is_none());
    host.state.pending_secret.as_mut().unwrap().name = name.into();
    paint(&mut host);
    host.state.session_id = Some(Uuid::new_v4());
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(stored_secret(&host, name).is_none());
    host.state.session_id = Some(host.session_id);
    paint(&mut host);
    terminal_key(&mut host, KeyCode::Enter).await;
    pump_secret_events(&mut host);
    assert!(host.state.pending_secret.is_none());
    assert_eq!(stored_secret(&host, name), Some(value));
    assert!(secret_store_for(&host).list_global().unwrap().is_empty());

    let _next = host
        .secrets
        .ask(
            host.session_id,
            "next".into(),
            host.runtime.workspace_root.clone(),
            crate::secrets::validate_secret_request(name, None, Some("global")).unwrap(),
        )
        .unwrap();
    pump_secret_events(&mut host);
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Esc).await;
    pump_secret_events(&mut host);
    assert!(host.state.pending_secret.is_none());
    assert!(secret_store_for(&host).list_global().unwrap().is_empty());
    endpoint.shutdown();
}

fn ask_form(
    host: &mut Host,
    session: Uuid,
    prompts: serde_json::Value,
) -> crate::questions::QuestionWait {
    let prompts: Vec<crate::questions::QuestionPrompt> =
        serde_json::from_value(prompts["questions"].clone()).unwrap();
    let wait = host
        .questions
        .ask(
            session,
            format!("form-{session}"),
            crate::questions::validate_questions(&prompts).unwrap(),
        )
        .unwrap();
    pump_question_events(host);
    wait
}

fn answers(wait: crate::questions::QuestionWait) -> Vec<crate::questions::AnswerValue> {
    let crate::questions::QuestionOutcome::Answered(values) =
        wait.into_receiver().1.try_recv().unwrap()
    else {
        panic!("Expected answers")
    };
    values
}

#[tokio::test]
async fn question_submission_uses_a_fresh_frame_for_each_prompt_and_selection() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("private draft");
    let session = host.session_id;
    let wait = ask_form(&mut host, session, question_args_two());
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.pending_question.as_ref().unwrap().index, 0);
    assert!(host.awaiting_confirmation_frame());
    assert!(paint(&mut host).contains("Which framework"));
    assert!(host.can_answer_question());
    terminal_key(&mut host, KeyCode::Down).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    let form = host.state.pending_question.as_ref().unwrap();
    assert_eq!(form.index, 0);
    assert!(form.draft().unwrap().selected.is_empty());
    assert!(paint(&mut host).contains("Svelte"));
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Enter).await;
    let form = host.state.pending_question.as_ref().unwrap();
    assert_eq!(form.index, 1);
    assert!(form.error.is_none());
    assert!(paint(&mut host).contains("Which features"));
    for key in [
        KeyCode::Char(' '),
        KeyCode::Down,
        KeyCode::Char(' '),
        KeyCode::Enter,
    ] {
        terminal_key(&mut host, key).await;
    }
    assert!(host.awaiting_confirmation_frame());
    let text = paint(&mut host);
    assert!(text.contains("☑ Auth") && text.contains("☑ Billing"));
    host.handle_terminal_event(held(KeyCode::Enter)).await;
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::SHIFT,
    )))
    .await;
    assert!(host.can_answer_question());
    host.handle_terminal_event(Event::Resize(60, 14)).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    super::fork_picker::draw(&mut host, 17, 5);
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    paint(&mut host);
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(host.state.reviewing_questions() && host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    let review = paint(&mut host);
    for label in [
        "Review answers",
        "Svelte",
        "Auth",
        "Billing",
        "Enter submit",
        "Tab revise",
    ] {
        assert!(review.contains(label), "{label:?} missing in {review}");
    }
    host.handle_terminal_event(held(KeyCode::Enter)).await;
    assert_eq!(host.questions.pending().len(), 1);
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(host.questions.pending().is_empty());
    let result = answers(wait);
    assert_eq!(result[0].labels, ["Svelte"]);
    assert_eq!(result[1].labels, ["Auth", "Billing"]);
    assert_eq!(host.state.composer.text(), "private draft");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn question_submission_disarms_for_other_edits_hidden_tabs_and_a_replaced_child() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let child = Uuid::new_v4();
    host.active_job = Some(9);
    host.turn_children.insert(child);
    let wait = ask_form(&mut host, child, question_args_one());
    let backlog = ask_form(&mut host, session, question_args_one());
    for key in [
        KeyCode::Up,
        KeyCode::Enter,
        KeyCode::Char('雪'),
        KeyCode::Enter,
    ] {
        terminal_key(&mut host, key).await;
    }
    assert!(host.awaiting_confirmation_frame());
    assert!(paint(&mut host).contains('雪'));
    host.handle_terminal_event(Event::Paste("答案".into()))
        .await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 2);
    let screen = paint(&mut host);
    // TestBackend reserves a following cell for each wide glyph.
    assert!(screen.contains("雪 答 案 ▏"), "{screen}");
    assert_eq!(
        host.state
            .pending_question
            .as_ref()
            .unwrap()
            .draft()
            .unwrap()
            .custom_text(),
        "雪答案"
    );
    host.handle_terminal_event(Event::FocusLost).await;
    host.handle_terminal_event(Event::FocusGained).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 2);
    paint(&mut host);
    host.state.session_id = Some(Uuid::new_v4());
    terminal_key(&mut host, KeyCode::Enter).await;
    host.state.session_id = Some(session);
    assert!(host.awaiting_confirmation_frame());
    paint(&mut host);
    host.turn_children.remove(&child);
    terminal_key(&mut host, KeyCode::Enter).await;
    host.turn_children.insert(child);
    assert!(host.awaiting_confirmation_frame());
    paint(&mut host);
    let form = host.state.pending_question.as_mut().unwrap();
    let id = std::mem::take(&mut form.call_id);
    terminal_key(&mut host, KeyCode::Enter).await;
    host.state.pending_question.as_mut().unwrap().call_id = id;
    assert!(host.awaiting_confirmation_frame());
    assert_eq!(host.questions.pending().len(), 2);
    paint(&mut host);
    terminal_key(&mut host, KeyCode::Enter).await;
    let result = answers(wait);
    assert_eq!(result[0].custom.as_deref(), Some("雪答案"));
    pump_question_events(&mut host);
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending()[0].id, backlog.id());
    terminal_key(&mut host, KeyCode::Esc).await;
    assert!(matches!(
        backlog.into_receiver().1.await.unwrap(),
        crate::questions::QuestionOutcome::Skipped
    ));
    pump_question_events(&mut host);
    assert!(host.state.pending_question.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn question_submission_waits_for_every_wrapped_answer_and_its_prompt_on_small_screens() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let long = "猫".repeat(91);
    let prompts = serde_json::json!({"questions":[{
        "question":format!("Read this question {} done","test ".repeat(38)),
        "header":"long multi-select header",
        "options":[{"label":"One","description":long},{"label":"Two","description":"second choice"}],
        "multiple":true
    }]});
    let wait = ask_form(&mut host, session, prompts);
    for key in [KeyCode::Char(' '), KeyCode::Down, KeyCode::Char(' ')] {
        terminal_key(&mut host, key).await;
    }
    let first = super::fork_picker::draw(&mut host, 40, 11);
    assert!(
        first.contains("☑ Two") && !first.contains("Read this question"),
        "{first}"
    );
    assert!(first.contains("PgUp to read"));
    assert!(!host.can_answer_question());
    terminal_key(&mut host, KeyCode::Enter).await;
    let mut screens = String::new();
    for _ in 0..15 {
        terminal_key(&mut host, KeyCode::PageUp).await;
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.questions.pending().len(), 1);
        screens.push_str(&super::fork_picker::draw(&mut host, 40, 11));
        if host.can_answer_question() {
            break;
        }
    }
    assert!(
        screens.contains("☑ One") && screens.contains("Read this question"),
        "{screens}"
    );
    assert!(host.can_answer_question());
    let resized = super::fork_picker::draw(&mut host, 36, 11);
    assert!(!host.can_answer_question(), "{resized}");
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    // A longer Other answer cannot hide behind the horizontal caret window.
    terminal_key(&mut host, KeyCode::Down).await;
    let value = format!("first {} last", "雪".repeat(111));
    host.handle_terminal_event(Event::Paste(value.clone()))
        .await;
    let cropped = super::fork_picker::draw(&mut host, 40, 11);
    assert!(
        cropped.contains("last▏") && !cropped.contains("first"),
        "{cropped}"
    );
    assert!(!host.can_answer_question());
    let mut seen = String::new();
    for _ in 0..20 {
        let frame = super::fork_picker::draw(&mut host, 40, 11);
        seen.push_str(&frame);
        if host.can_answer_question() {
            break;
        }
        terminal_key(&mut host, KeyCode::Enter).await;
        let key = if frame.contains("PgUp to read") {
            KeyCode::PageUp
        } else {
            assert!(frame.contains("PgDn to read"), "{frame}");
            KeyCode::PageDown
        };
        terminal_key(&mut host, key).await;
        assert!(host.awaiting_confirmation_frame());
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.questions.pending().len(), 1);
    }
    assert!(seen.contains("Full answer") && seen.contains("first") && seen.contains("last"));
    assert!(host.can_answer_question());
    terminal_key(&mut host, KeyCode::Enter).await;
    let result = answers(wait);
    assert_eq!(result[0].labels, ["One", "Two"]);
    assert_eq!(result[0].custom.as_deref(), Some(value.as_str()));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn question_tabs_preserve_custom_cursor_and_only_submit_revised_answers() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let wait = ask_form(&mut host, session, question_args_two());
    let first = paint(&mut host);
    assert!(
        first.contains("1. Framework") && first.contains("Submit") && first.contains("Shift+Tab")
    );
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.question_tab(), Some(1));
    for key in [
        KeyCode::Char(' '),
        KeyCode::Up,
        KeyCode::Char('a'),
        KeyCode::Char('b'),
        KeyCode::Left,
    ] {
        terminal_key(&mut host, key).await;
    }
    assert_eq!(host.state.question_tab(), Some(1));
    let editor = paint(&mut host);
    assert!(
        editor.contains("a▏b") && editor.contains("☑ Auth"),
        "{editor}"
    );
    terminal_key(&mut host, KeyCode::Tab).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    assert!(host.state.reviewing_questions());
    let review = paint(&mut host);
    for label in [
        "Review answers",
        "✓ React",
        "✓ Auth",
        "Other",
        "ab",
        "Enter submit",
    ] {
        assert!(review.contains(label), "{label:?} missing in {review}");
    }
    host.handle_terminal_event(Event::Paste("not in a hidden field".into()))
        .await;
    terminal_key(&mut host, KeyCode::Char('x')).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::BackTab,
        KeyModifiers::SHIFT,
    )))
    .await;
    let form = host.state.pending_question.as_ref().unwrap();
    assert_eq!(form.index, 1);
    assert_eq!(form.highlighted, 3);
    assert!(form.editing_custom);
    assert_eq!(form.drafts[1].custom_text(), "ab");
    assert_eq!(form.drafts[1].cursor, 1);
    terminal_key(&mut host, KeyCode::Char('雪')).await;
    terminal_key(&mut host, KeyCode::Right).await;
    assert_eq!(host.state.question_tab(), Some(1));
    assert_eq!(
        host.state.pending_question.as_ref().unwrap().drafts[1].cursor,
        3
    );
    host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT)))
        .await;
    assert_eq!(host.state.question_tab(), Some(0));
    assert!(paint(&mut host).contains("◉ React"));
    terminal_key(&mut host, KeyCode::Down).await;
    assert!(paint(&mut host).contains("Svelte"));
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.question_tab(), Some(1));
    let form = host.state.pending_question.as_ref().unwrap();
    assert!(form.editing_custom);
    assert_eq!(form.draft().unwrap().custom_text(), "a雪b");
    assert_eq!(form.draft().unwrap().cursor, 3);
    paint(&mut host);
    terminal_key(&mut host, KeyCode::Enter).await;
    let review = paint(&mut host);
    assert!(review.contains("✓ Svelte") && !review.contains("React"));
    assert!(review.contains("a雪 b") && !review.contains("hidden field"));
    assert!(host.can_answer_question());
    host.handle_terminal_event(Event::Resize(42, 10)).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    let clipped = super::fork_picker::draw(&mut host, 42, 10);
    assert!(
        clipped.contains("PgDn to read") && !clipped.contains("Enter submit"),
        "{clipped}"
    );
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    for _ in 0..5 {
        terminal_key(&mut host, KeyCode::PageDown).await;
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.questions.pending().len(), 1);
        let next = super::fork_picker::draw(&mut host, 42, 10);
        if host.can_answer_question() {
            assert!(next.contains("Enter submit"));
            break;
        }
    }
    assert!(host.can_answer_question());
    host.state.transcript_epoch = host.state.transcript_epoch.wrapping_add(1);
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    assert!(paint(&mut host).contains("Enter submit"));
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(host.questions.pending().is_empty());
    let result = answers(wait);
    assert_eq!(result[0].labels, ["Svelte"]);
    assert_eq!(result[1].labels, ["Auth"]);
    assert_eq!(result[1].custom.as_deref(), Some("a雪b"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn question_tabs_do_not_pick_unanswered_options_and_cancel_without_partial_submission() {
    use crate::questions::QuestionOutcome;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let wait = ask_form(&mut host, session, question_args_two());
    let next = ask_form(&mut host, session, question_args_two());
    paint(&mut host);
    terminal_key(&mut host, KeyCode::Right).await;
    terminal_key(&mut host, KeyCode::Down).await;
    terminal_key(&mut host, KeyCode::Char(' ')).await;
    terminal_key(&mut host, KeyCode::Right).await;
    let summary = paint(&mut host);
    assert!(summary.contains("Not answered") && summary.contains("✓ Billing"));
    assert!(summary.contains("Enter fill missing") && !summary.contains("Enter submit"));
    terminal_key(&mut host, KeyCode::Enter).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.question_tab(), Some(0));
    let form = host.state.pending_question.as_ref().unwrap();
    assert!(!form.drafts[0].has_answer());
    assert_eq!(form.drafts[1].selected, [1]);
    terminal_key(&mut host, KeyCode::Left).await;
    assert!(host.state.reviewing_questions());
    host.handle_terminal_event(held(KeyCode::BackTab)).await;
    assert!(host.state.reviewing_questions());
    terminal_key(&mut host, KeyCode::Esc).await;
    assert!(matches!(
        wait.into_receiver().1.try_recv().unwrap(),
        QuestionOutcome::Skipped
    ));
    pump_question_events(&mut host);
    let replacement = paint(&mut host);
    assert!(replacement.contains("Question 1 of 2"));
    assert_eq!(host.state.question_tab(), Some(0));
    terminal_key(&mut host, KeyCode::Enter).await;
    terminal_key(&mut host, KeyCode::Up).await;
    terminal_key(&mut host, KeyCode::Char('A')).await;
    terminal_key(&mut host, KeyCode::Tab).await;
    assert!(host.state.reviewing_questions());
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    )))
    .await;
    assert!(matches!(
        next.into_receiver().1.try_recv().unwrap(),
        QuestionOutcome::Cancelled
    ));
    assert!(host.questions.pending().is_empty() && host.state.pending_question.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
#[tokio::test]
async fn question_review_retains_all_spaces_and_graphemes_at_narrow_wrapping_boundaries() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let wait = ask_form(&mut host, session, question_args_two());
    let answer = format!(
        "{}   résumé   雪 👩‍💻   keep  all   separators",
        "x".repeat(23)
    );
    terminal_key(&mut host, KeyCode::Up).await;
    host.handle_terminal_event(Event::Paste(answer.clone()))
        .await;
    let form = host.state.pending_question.as_ref().unwrap();
    for width in [22, 23, 24, 29, 37] {
        let rows = render::question_modal_lines(form, width, &crate::tui::theme::Theme::default());
        let start = rows
            .iter()
            .position(|line| line.to_string().trim() == "Full answer")
            .unwrap()
            + 1;
        assert!(rows[start..].iter().all(|line| line.width() <= width));
        assert_eq!(
            rows[start..]
                .iter()
                .map(ToString::to_string)
                .collect::<String>(),
            answer
        );
    }
    terminal_key(&mut host, KeyCode::Tab).await;
    terminal_key(&mut host, KeyCode::Char(' ')).await;
    terminal_key(&mut host, KeyCode::Tab).await;
    assert!(paint(&mut host).contains("keep  all   separators"));
    terminal_key(&mut host, KeyCode::Enter).await;
    let result = answers(wait);
    assert_eq!(result[0].custom.as_deref(), Some(answer.as_str()));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

mod question_pointer {
    use super::*;
    use crossterm::event::{
        MouseButton::Left,
        MouseEvent,
        MouseEventKind::{self, Down, Drag, ScrollDown, ScrollUp, Up},
    };

    fn at(host: &mut Host, cols: u16, rows: u16, label: &str) -> (u16, u16) {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(cols, rows)).unwrap();
        terminal
            .draw(|frame| render::draw_interactive(frame, &mut host.state))
            .unwrap();
        let buffer = terminal.backend().buffer();
        for y in 0..rows {
            let line: Vec<_> = (0..cols)
                .map(|x| buffer.cell((x, y)).unwrap().symbol())
                .collect();
            for x in 0..line.len() {
                if line[x..].concat().starts_with(label) {
                    return (x as u16, y);
                }
            }
        }
        panic!("No control {label:?} at {cols}x{rows}: {buffer:?}");
    }

    async fn mouse(host: &mut Host, kind: MouseEventKind, (column, row): (u16, u16)) -> bool {
        host.handle_terminal_event(Event::Mouse(MouseEvent {
            column,
            row,
            kind,
            modifiers: KeyModifiers::NONE,
        }))
        .await
    }

    async fn click(host: &mut Host, label: &str) {
        let pos = at(host, 110, 30, label);
        mouse(host, Down(Left), pos).await;
        assert_eq!(at(host, 110, 30, label), pos);
        assert!(mouse(host, Up(Left), pos).await, "{label}");
        assert!(host.awaiting_confirmation_frame(), "{label}");
        terminal_key(host, KeyCode::Enter).await;
        assert_eq!(host.questions.pending().len(), 1, "{label}");
    }

    #[tokio::test]
    async fn question_pointer_selects_only_painted_rows_and_tabs_without_sending() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host.state.composer.set_text("keep this draft");
        host.state.view.mouse_capture = true;
        let session = host.session_id;
        let wait = ask_form(&mut host, session, question_args_two());
        click(&mut host, "Svelte").await;
        assert_eq!(host.state.question_tab(), Some(0));
        assert_eq!(
            host.state.pending_question.as_ref().unwrap().drafts[0].selected,
            [1]
        );
        click(&mut host, "2 ○").await;
        assert_eq!(host.state.question_tab(), Some(1));
        click(&mut host, "Billing").await;
        click(&mut host, "Search").await;
        click(&mut host, "Other…").await;
        let editor = host.state.pending_question.as_ref().unwrap();
        assert!(editor.editing_custom && editor.highlighted == 3);
        terminal_key(&mut host, KeyCode::Char('雪')).await;
        terminal_key(&mut host, KeyCode::Left).await;
        click(&mut host, "Other…").await;
        assert_eq!(
            host.state
                .pending_question
                .as_ref()
                .unwrap()
                .draft()
                .unwrap()
                .cursor,
            0
        );
        click(&mut host, "Submit").await;
        assert!(host.state.reviewing_questions());
        // Neither a second click on Submit nor the keyboard hint is an action.
        click(&mut host, "Submit").await;
        let prompt = at(&mut host, 110, 30, "Enter submit");
        mouse(&mut host, Down(Left), prompt).await;
        assert!(!mouse(&mut host, Up(Left), prompt).await);
        assert_eq!(host.questions.pending().len(), 1);
        assert_eq!(host.state.composer.text(), "keep this draft");
        assert!(host.can_answer_question());
        terminal_key(&mut host, KeyCode::Enter).await;
        let result = answers(wait);
        assert_eq!(result[0].labels, ["Svelte"]);
        assert_eq!(result[1].labels, ["Billing", "Search"]);
        assert_eq!(result[1].custom.as_deref(), Some("雪"));
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn question_pointer_ignores_stale_dragged_and_uncaptured_gestures() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = true;
        let session = host.session_id;
        let mut prompts = question_args_one();
        prompts["questions"][0]["options"][1]["label"] = serde_json::json!("POINTER_UI");
        let wait = ask_form(&mut host, session, prompts);
        for case in [
            "release",
            "drag",
            "other cell",
            "modified",
            "disabled",
            "resize",
            "resized back",
            "focus",
            "wheel",
            "epoch",
            "owner",
            "changed call",
            "abandoned",
        ] {
            let pos = at(&mut host, 110, 30, "POINTER_UI");
            assert_eq!(
                host.state.question_pointer.target(pos.0, pos.1),
                Some(render::QuestionTarget::Choice(1))
            );
            if case != "release" {
                mouse(&mut host, Down(Left), pos).await;
            }
            let mut modifiers = KeyModifiers::NONE;
            let mut end = pos;
            match case {
                "release" => {}
                "drag" => {
                    mouse(&mut host, Drag(Left), pos).await;
                }
                "other cell" => end.0 += 1,
                "modified" => modifiers = KeyModifiers::ALT,
                "disabled" => host.state.view.mouse_capture = false,
                "resize" => {
                    host.handle_terminal_event(Event::Resize(90, 22)).await;
                }
                "resized back" => {
                    super::super::fork_picker::draw(&mut host, 31, 8);
                    paint(&mut host);
                }
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                "wheel" => {
                    mouse(&mut host, ScrollDown, pos).await;
                }
                "epoch" => {
                    host.state.transcript_epoch = host.state.transcript_epoch.wrapping_add(1)
                }
                "owner" => host.state.session_id = Some(Uuid::new_v4()),
                "changed call" => {
                    host.state.pending_question.as_mut().unwrap().call_id = "wrong".into()
                }
                "abandoned" => assert!(host.questions.abandon(wait.id())),
                _ => unreachable!(),
            }
            let release = MouseEvent {
                column: end.0,
                row: end.1,
                kind: Up(Left),
                modifiers,
            };
            assert!(
                !host.handle_terminal_event(Event::Mouse(release)).await,
                "{case}"
            );
            host.state.view.mouse_capture = true;
            host.state.session_id = Some(session);
            let form = host.state.pending_question.as_mut().unwrap();
            form.call_id = format!("form-{session}");
            assert_eq!(form.highlighted, 0, "{case}");
            assert!(
                form.draft().unwrap().selected.is_empty() && !form.submitting,
                "{case}"
            );
            assert!(!mouse(&mut host, Up(Left), pos).await, "{case}");
        }
        assert!(host.questions.pending().is_empty());
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }

    #[tokio::test]
    async fn question_pointer_wheel_owns_stacked_prompts_and_only_pages_visible_content() {
        let endpoint = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = true;
        let session = host.session_id;
        host.state
            .present_permission(opencode_core::PermissionRequest {
                session_id: session,
                id: Uuid::new_v4(),
                action: opencode_core::PermissionAction::Read,
                target: "private/".repeat(500),
                description: None,
            });
        paint(&mut host);
        assert_eq!(host.state.permission_view.unwrap().offset, 0);
        let name = "SYNTHETIC_REQUEST";
        let _secret = host
            .secrets
            .ask(
                session,
                "guide".into(),
                host.runtime.workspace_root.clone(),
                crate::secrets::validate_secret_request(name, None, None).unwrap(),
            )
            .unwrap();
        pump_secret_events(&mut host);
        paint(&mut host);
        let wait = ask_form(
            &mut host,
            session,
            serde_json::json!({"questions":[{
                "question":"Choose","custom":false,"options":[
                    {"label":"FIRST"},{"label":"Two"},{"label":"Three"},{"label":"Four"},
                    {"label":"Five"},{"label":"Six"},{"label":"Seven"},{"label":"LAST"}
                ]
            }]}),
        );
        let first = at(&mut host, 36, 10, "FIRST");
        assert!(!mouse(&mut host, ScrollDown, (0, 0)).await);
        assert_eq!(host.state.question_page.unwrap().offset, 0);
        mouse(&mut host, Down(Left), first).await;
        assert!(mouse(&mut host, ScrollDown, first).await);
        assert!(host.awaiting_confirmation_frame());
        let last = at(&mut host, 36, 10, "LAST");
        assert!(host.state.question_page.unwrap().offset > 0);
        assert!(!mouse(&mut host, Up(Left), first).await);
        assert!(host
            .state
            .pending_question
            .as_ref()
            .unwrap()
            .draft()
            .unwrap()
            .selected
            .is_empty());
        assert!(mouse(&mut host, ScrollUp, last).await);
        assert_eq!(first, at(&mut host, 36, 10, "FIRST"));
        assert_eq!(host.state.question_page.unwrap().offset, 0);
        terminal_key(&mut host, KeyCode::Esc).await;
        pump_question_events(&mut host);
        assert!(matches!(
            wait.into_receiver().1.try_recv().unwrap(),
            crate::questions::QuestionOutcome::Skipped
        ));
        let blocked = at(&mut host, 110, 30, "Enter save");
        for kind in [Down(Left), Up(Left), ScrollDown, ScrollUp] {
            assert!(!mouse(&mut host, kind, blocked).await);
        }
        assert!(host.state.permission_view.is_none());
        assert_eq!(host.secrets.pending().len(), 1);
        assert!(stored_secret(&host, name).is_none());
        terminal_key(&mut host, KeyCode::Esc).await;
        pump_secret_events(&mut host);
        paint(&mut host);
        assert!(host
            .state
            .pending_permission
            .as_ref()
            .unwrap()
            .answered
            .is_none());
        assert_eq!(host.state.permission_view.unwrap().offset, 0);
        assert!(mouse(&mut host, ScrollDown, blocked).await);
        assert!(host.state.permission_view.unwrap().offset > 0);
        assert!(endpoint.turn_requests().is_empty());
        endpoint.shutdown();
    }
}

#[tokio::test]
async fn unsupported_custom_input_keeps_the_entire_answer_and_caret_until_a_visible_correction() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let wait = ask_form(&mut host, session, question_args_one());
    for key in [
        KeyCode::Up,
        KeyCode::Enter,
        KeyCode::Char('A'),
        KeyCode::Char('B'),
        KeyCode::Left,
    ] {
        terminal_key(&mut host, key).await;
    }
    paint(&mut host);
    for event in [
        Event::Paste("reject\u{202e}whole".into()),
        Event::Key(KeyEvent::new(KeyCode::Char('\u{200b}'), KeyModifiers::NONE)),
        Event::Paste("reject\u{e0074}whole".into()),
    ] {
        host.handle_terminal_event(event).await;
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.questions.pending().len(), 1);
        let screen = paint(&mut host);
        assert!(
            screen.contains("Invisible or control characters blocked"),
            "{screen}"
        );
        let form = host.state.pending_question.as_ref().unwrap();
        let draft = form.draft().unwrap();
        assert!(form.editing_custom);
        assert_eq!(draft.custom_text(), "AB");
        assert_eq!(draft.cursor, 1);
        assert!(draft.selected.is_empty());
        assert!(!screen.contains("reject") && !screen.contains("whole"));
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.questions.pending().len(), 1);
    }
    let correction = "मी ک\u{200c}ش क्\u{200d}ष e\u{301} 🇻🇳 👩\u{200d}💻";
    host.handle_terminal_event(Event::Paste(correction.into()))
        .await;
    assert!(!paint(&mut host).contains("Invisible or control"));
    terminal_key(&mut host, KeyCode::Enter).await;
    let result = answers(wait);
    assert_eq!(result[0].custom, Some(format!("A{correction}B")));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn question_shortcuts_choose_without_advancing_and_keep_other_as_text() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    host.state.view.mouse_capture = false;
    host.state.composer.set_text("unfinished prompt");
    let wait = ask_form(&mut host, session, question_args_two());
    let screen = paint(&mut host);
    for hint in [
        "1–3 select",
        "j/k move",
        "h/l fields",
        "1 ○ React",
        "2 ○ Svelte",
        "3 ○ Other…",
    ] {
        assert!(screen.contains(hint), "{hint:?} in {screen}");
    }
    for (ch, index) in [('j', 1), ('k', 0), ('2', 1)] {
        terminal_key(&mut host, KeyCode::Char(ch)).await;
        assert!(host.awaiting_confirmation_frame());
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.question_tab(), Some(0));
        assert_eq!(
            host.state.pending_question.as_ref().unwrap().highlighted,
            index
        );
        paint(&mut host);
    }
    assert!(paint(&mut host).contains("2 ◉ Svelte"));
    terminal_key(&mut host, KeyCode::Char('l')).await;
    terminal_key(&mut host, KeyCode::Char('2')).await; // predates this field
    let second = paint(&mut host);
    assert!(second.contains("2 ☐ Billing") && second.contains("4 ☐ Other…"));
    for (ch, label) in [
        ('3', "☑ Search"),
        ('2', "☑ Billing"),
        ('2', "☐ Billing"),
        ('1', "☑ Auth"),
    ] {
        terminal_key(&mut host, KeyCode::Char(ch)).await;
        host.handle_terminal_event(held(KeyCode::Char(ch))).await;
        assert!(paint(&mut host).contains(label));
    }
    terminal_key(&mut host, KeyCode::Char('4')).await;
    host.handle_terminal_event(held(KeyCode::Char('4'))).await;
    let other = paint(&mut host);
    assert!(other.contains("Type your answer…") && other.contains("✎ Other…"));
    assert!(!other.contains("j/k move") && !other.contains("1 ☑ Auth"));
    // Esc exits the editor. Typing on the highlighted Other row reopens
    // it with the very first key, even if that key normally picks a row.
    terminal_key(&mut host, KeyCode::Esc).await;
    for ch in "3hjkl".chars() {
        terminal_key(&mut host, KeyCode::Char(ch)).await;
    }
    host.handle_terminal_event(Event::Paste("1k".into())).await;
    assert!(paint(&mut host).contains("3hjkl1k▏"));
    terminal_key(&mut host, KeyCode::Enter).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    let review = paint(&mut host);
    assert!(review.contains("Review answers") && review.contains("Enter submit"));
    terminal_key(&mut host, KeyCode::Char('h')).await;
    assert!(paint(&mut host).contains("3hjkl1k▏"));
    terminal_key(&mut host, KeyCode::Tab).await;
    assert!(paint(&mut host).contains("Enter submit"));
    terminal_key(&mut host, KeyCode::Enter).await;
    let result = answers(wait);
    assert_eq!(result[0].labels, ["Svelte"]);
    assert_eq!(result[1].labels, ["Auth", "Search"]);
    assert_eq!(result[1].custom.as_deref(), Some("3hjkl1k"));
    assert_eq!(host.state.composer.text(), "unfinished prompt");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn question_shortcuts_require_the_painted_owner_and_a_fresh_press() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let wait = ask_form(&mut host, session, question_args_two());
    terminal_key(&mut host, KeyCode::Char('2')).await;
    for case in [
        "resize",
        "epoch",
        "clipboard",
        "focus",
        "hidden",
        "call",
        "repeat",
        "alt",
        "abandoned",
    ] {
        assert!(paint(&mut host).contains("2 ○ Svelte"));
        let mut old_call = None;
        match case {
            "resize" => {
                host.handle_terminal_event(Event::Resize(42, 11)).await;
            }
            "epoch" => host.state.transcript_epoch = host.state.transcript_epoch.wrapping_add(1),
            "clipboard" => {
                host.handle_terminal_event(Event::Paste("2jl".into())).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "hidden" => {
                super::fork_picker::draw(&mut host, 15, 5);
            }
            "call" => {
                old_call = Some(std::mem::take(
                    &mut host.state.pending_question.as_mut().unwrap().call_id,
                ))
            }
            "abandoned" => assert!(host.questions.abandon(wait.id())),
            _ => {}
        }
        for ch in ['2', 'j', 'l'] {
            let event = match case {
                "repeat" => held(KeyCode::Char(ch)),
                "alt" => Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT)),
                _ => Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE)),
            };
            host.handle_terminal_event(event).await;
        }
        let form = host.state.pending_question.as_mut().unwrap();
        assert_eq!((form.index, form.highlighted), (0, 0), "{case}");
        assert!(form.drafts.iter().all(|d| !d.has_answer()), "{case}");
        if let Some(call) = old_call {
            form.call_id = call;
        }
    }
    assert!(host.questions.pending().is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn question_radio_enter_confirms_the_fresh_highlight_over_a_previous_pick() {
    let endpoint = MockAnthropic::start().await;
    for pick in [KeyCode::Char('2'), KeyCode::Char(' ')] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        let session = host.session_id;
        host.state.composer.set_text("other draft");
        let form = serde_json::json!({"questions":[{"question":"Where?", "options":[
            {"label":"First"}, {"label":"Second"}
        ]}]});
        let wait = ask_form(&mut host, session, form);
        paint(&mut host);
        if pick == KeyCode::Char(' ') {
            terminal_key(&mut host, KeyCode::Down).await;
            paint(&mut host);
        }
        terminal_key(&mut host, pick).await;
        assert!(paint(&mut host).contains("2 ◉ Second"));
        let id = host.questions.pending()[0].id;
        terminal_key(&mut host, KeyCode::Up).await;
        // Moving the highlight is reversible until a fresh Enter.
        terminal_key(&mut host, KeyCode::Enter).await;
        let modal = host.state.focused_question().unwrap();
        assert_eq!(modal.question_id, id);
        assert_eq!(modal.highlighted, 0);
        assert_eq!(modal.draft().unwrap().selected, [1]);
        paint(&mut host);
        host.handle_terminal_event(held(KeyCode::Enter)).await;
        assert_eq!(host.questions.pending()[0].id, id);
        terminal_key(&mut host, KeyCode::Enter).await;
        let result = answers(wait);
        assert_eq!(result[0].labels, ["First"]);
        assert_eq!(result[0].custom, None);
        assert_eq!(host.state.composer.text(), "other draft");
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn question_radio_after_other_requires_fresh_review_across_wrapped_pages() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let form = serde_json::json!({"questions":[{"question":"Where?", "options":[
        {"label":"First", "description": "read each wrapped row ".repeat(8)},
        {"label":"Second"}
    ]}]});
    let wait = ask_form(&mut host, session, form);
    paint(&mut host);
    terminal_key(&mut host, KeyCode::Up).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    host.handle_terminal_event(Event::Paste("LOCAL_DRAFT".into()))
        .await;
    assert!(paint(&mut host).contains("LOCAL_DRAFT"));
    terminal_key(&mut host, KeyCode::Esc).await;
    assert!(paint(&mut host).contains("LOCAL_DRAFT"));
    terminal_key(&mut host, KeyCode::Down).await;
    let mut pages = String::new();
    for _ in 0..12 {
        let frame = super::fork_picker::draw(&mut host, 36, 10);
        pages.push_str(&frame);
        if host.can_answer_question() {
            break;
        }
        terminal_key(&mut host, KeyCode::Enter).await;
        let key = if frame.contains("PgUp to read") {
            KeyCode::PageUp
        } else {
            assert!(frame.contains("PgDn to read"), "{frame}");
            KeyCode::PageDown
        };
        terminal_key(&mut host, key).await;
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.questions.pending().len(), 1);
    }
    assert!(
        pages.contains("PgDn to read") && pages.contains("LOCAL_DRAFT"),
        "{pages}"
    );
    assert!(host.can_answer_question());
    assert_eq!(
        host.state
            .focused_question()
            .unwrap()
            .draft()
            .unwrap()
            .custom_text(),
        "LOCAL_DRAFT"
    );
    terminal_key(&mut host, KeyCode::Enter).await;
    let result = answers(wait);
    assert_eq!(result[0].labels, ["First"]);
    assert_eq!(result[0].custom, None);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn question_shortcuts_follow_absolute_numbers_when_long_labels_scroll() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let prompts = serde_json::json!({"questions":[{"question":"Where?", "options":[
        {"label":"Long initial choice with several wrapped words here extending to the very end"},
        {"label":"Beta"}, {"label":"Three"}, {"label":"Four"}, {"label":"Five"},
        {"label":"Six"}, {"label":"Seven"}, {"label":"Eight"}
    ]}]});
    let wait = ask_form(&mut host, session, prompts);
    let draw = |host: &mut Host| super::fork_picker::draw(host, 41, 9);
    let first = draw(&mut host);
    assert_eq!(first.matches("1 ○ ").count(), 1, "{first}");
    assert!(!first.contains("8 ○ Eight"));
    terminal_key(&mut host, KeyCode::Char('8')).await;
    assert!(host.state.pending_question.as_ref().unwrap().drafts[0]
        .selected
        .is_empty());
    draw(&mut host);
    terminal_key(&mut host, KeyCode::PageDown).await;
    let second = draw(&mut host);
    assert!(
        second.contains("2 ○ Beta") && !second.contains("1 ○ "),
        "{second}"
    );
    terminal_key(&mut host, KeyCode::Char('1')).await;
    assert!(host.state.pending_question.as_ref().unwrap().drafts[0]
        .selected
        .is_empty());
    let mut last = draw(&mut host);
    for _ in 0..3 {
        if last.contains("9 ○ Other…") {
            break;
        }
        terminal_key(&mut host, KeyCode::PageDown).await;
        last = draw(&mut host);
    }
    assert!(
        last.contains("8 ○ Eight") && last.contains("9 ○ Other…"),
        "{last}"
    );
    terminal_key(&mut host, KeyCode::Char('8')).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    let wide = paint(&mut host);
    assert!(wide.contains("8 ◉ Eight") && wide.contains("9 ○ Other…"));
    terminal_key(&mut host, KeyCode::Char('9')).await;
    assert!(paint(&mut host).contains("Type your answer…"));
    terminal_key(&mut host, KeyCode::Char('9')).await;
    assert!(paint(&mut host).contains("9▏"));
    terminal_key(&mut host, KeyCode::Enter).await;
    let result = answers(wait);
    assert!(result[0].labels.is_empty());
    assert_eq!(result[0].custom.as_deref(), Some("9"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn question_shortcuts_scroll_review_but_never_confirm_a_page_change() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let wait = ask_form(&mut host, session, question_args_two());
    for ch in ['1', 'l', '2', 'l'] {
        paint(&mut host);
        terminal_key(&mut host, KeyCode::Char(ch)).await;
    }
    let draw = |host: &mut Host| super::fork_picker::draw(host, 41, 10);
    let first = draw(&mut host);
    assert!(
        first.contains("Review answers") && first.contains("PgDn to read"),
        "{first}"
    );
    for (ch, text) in [('j', "Billing"), ('k', "Which framework"), ('j', "Billing")] {
        terminal_key(&mut host, KeyCode::Char(ch)).await;
        assert!(host.awaiting_confirmation_frame());
        terminal_key(&mut host, KeyCode::Enter).await;
        let page = draw(&mut host);
        assert!(page.contains(text), "{page}");
        assert_eq!(host.questions.pending().len(), 1);
    }
    assert!(host.can_answer_question());
    terminal_key(&mut host, KeyCode::Enter).await;
    let result = answers(wait);
    assert_eq!(result[0].labels, ["React"]);
    assert_eq!(result[1].labels, ["Billing"]);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn question_fresh_enter_after_spinner_reflow_survives_late_resize() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let wait = ask_form(
        &mut host,
        session,
        json!({"questions":[
            {"question":"Choose a workflow","options":[{"label":"READ_FILES"},{"label":"DESCRIBE_CHANGES"}]},
            {"question":"Which destination?","options":[{"label":"SHOULD_NOT_INFER"},{"label":"EXPLICIT_DESTINATION"}]}
        ]}),
    );
    for question in ["Choose a workflow", "Which destination?"] {
        terminal_key(&mut host, KeyCode::Down).await;
        assert!(paint(&mut host).contains(question));
        terminal_key(&mut host, KeyCode::Enter).await;
    }
    assert!(host.state.reviewing_questions());
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(41, 10)).unwrap();
    let mut draw = |host: &mut Host, width, height| {
        terminal.backend_mut().resize(width, height);
        let frame = terminal
            .draw(|frame| render::draw_interactive(frame, &mut host.state))
            .unwrap();
        host.review_screen
            .painted(frame.area.as_size(), &host.state);
        frame
            .buffer
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
    };
    assert!(draw(&mut host, 41, 10).contains("PgDn to read"));
    terminal_key(&mut host, KeyCode::PageDown).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(host.awaiting_confirmation_frame());
    assert!(draw(&mut host, 41, 10).contains("Enter submit"));
    // The clock tick can make Ratatui redraw with new backend dimensions
    // before Crossterm delivers SIGWINCH. The next key comes only after
    // both answers and the submit prompt are actually on the new screen.
    let large = draw(&mut host, 112, 32);
    for label in [
        "Review answers",
        "DESCRIBE_CHANGES",
        "EXPLICIT_DESTINATION",
        "Enter submit",
    ] {
        assert!(large.contains(label), "{label}: {large}");
    }
    assert!(host.can_answer_question());
    assert!(host.review_screen.reflow.is_some());
    host.review_screen
        .verify(ratatui::layout::Size::new(112, 32), &mut host.state);
    host.handle_terminal_event(Event::Resize(112, 32)).await;
    assert!(host.review_screen.reflow.is_none());
    host.review_screen
        .verify(ratatui::layout::Size::new(112, 32), &mut host.state);
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(
        host.questions.pending().is_empty(),
        "lost the post-reflow Enter"
    );
    let result = answers(wait);
    assert_eq!(result[0].labels, ["DESCRIBE_CHANGES"]);
    assert_eq!(result[1].labels, ["EXPLICIT_DESTINATION"]);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn question_reflow_cannot_outlive_a_changed_or_unpainted_screen() {
    use ratatui::layout::Size;
    let endpoint = MockAnthropic::start().await;
    for case in [
        "unchanged",
        "before repaint",
        "new size",
        "stale notification",
        "duplicate",
        "focus lost",
        "edit",
        "unread",
        "other epoch",
    ] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        let session = host.session_id;
        let wait = ask_form(&mut host, session, question_args_one());
        let show = |host: &mut Host, w, h| {
            super::fork_picker::draw(host, w, h);
            host.review_screen.painted(Size::new(w, h), &host.state);
        };
        let target = Size::new(110, 30);
        if case == "unchanged" {
            show(&mut host, 110, 30);
        } else {
            show(&mut host, 100, 24);
        }
        if case != "before repaint" {
            show(&mut host, 110, 30);
            assert!(host.can_answer_question());
            assert_eq!(host.review_screen.reflow.is_some(), case != "unchanged");
        }
        let resize = Event::Resize(110, 30);
        match case {
            "before repaint" => host.review_screen.verify(target, &mut host.state),
            "new size" => {
                host.handle_terminal_event(resize).await;
                host.review_screen.verify(Size::new(8, 4), &mut host.state);
            }
            "stale notification" => {
                host.handle_terminal_event(Event::Resize(60, 12)).await;
            }
            "duplicate" => {
                host.handle_terminal_event(resize.clone()).await;
                assert!(host.can_answer_question());
                host.handle_terminal_event(resize).await;
            }
            _ => {
                match case {
                    "unchanged" => {}
                    "focus lost" => {
                        host.handle_terminal_event(Event::FocusLost).await;
                    }
                    "edit" => terminal_key(&mut host, KeyCode::Down).await,
                    "unread" => host.state.question_page.as_mut().unwrap().ready = false,
                    "other epoch" => {
                        host.state.transcript_epoch = host.state.transcript_epoch.wrapping_add(1)
                    }
                    _ => unreachable!(),
                }
                host.handle_terminal_event(resize).await;
            }
        }
        assert!(!host.can_answer_question(), "{case}");
        terminal_key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.questions.pending().len(), 1, "{case}");
        assert!(host.awaiting_confirmation_frame(), "{case}");
        terminal_key(&mut host, KeyCode::Esc).await;
        assert!(host.questions.pending().is_empty(), "{case}");
        drop(wait);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn question_all_toggles_visible_choices_in_order_and_preserves_a_separate_answer() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    host.state.view.mouse_capture = false;
    host.state.composer.set_text("draft kept");
    let wait = ask_form(&mut host, session, question_args_two());
    let a = KeyCode::Char('a');
    assert!(!paint(&mut host).contains("a select all"));
    terminal_key(&mut host, a).await;
    assert!(!host
        .state
        .pending_question
        .as_ref()
        .unwrap()
        .draft()
        .unwrap()
        .has_answer());
    // A non-shortcut on a single choice also retires the previous frame.
    assert!(host.awaiting_confirmation_frame());
    assert!(paint(&mut host).contains("Which framework"));
    assert!(host.can_answer_question());
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.question_tab(), Some(1));
    terminal_key(&mut host, a).await;
    let frame = paint(&mut host);
    assert!(
        frame.contains("a select all") && frame.contains("☐ Search"),
        "{frame}"
    );
    terminal_key(&mut host, KeyCode::Char('3')).await;
    assert!(paint(&mut host).contains("☑ Search"));
    terminal_key(&mut host, a).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.question_tab(), Some(1));
    assert!(host.awaiting_confirmation_frame());
    let frame = paint(&mut host);
    for text in [
        "a clear choices",
        "☑ Auth",
        "☑ Billing",
        "☑ Search",
        "☐ Other…",
    ] {
        assert!(frame.contains(text), "{frame}");
    }
    host.handle_terminal_event(held(a)).await;
    assert!(paint(&mut host).contains("a clear choices"));
    terminal_key(&mut host, a).await;
    assert!(paint(&mut host).contains("a select all"));
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(paint(&mut host).contains("Select at least one option"));
    terminal_key(&mut host, KeyCode::Char('4')).await;
    let other = paint(&mut host);
    assert!(!other.contains("a select all"));
    terminal_key(&mut host, a).await;
    assert!(paint(&mut host).contains("a▏"));
    terminal_key(&mut host, KeyCode::Up).await;
    assert!(paint(&mut host).contains("a select all"));
    for hint in ["a clear choices", "a select all", "a clear choices"] {
        terminal_key(&mut host, a).await;
        assert!(paint(&mut host).contains(hint));
        assert_eq!(
            host.state
                .pending_question
                .as_ref()
                .unwrap()
                .draft()
                .unwrap()
                .custom_text(),
            "a"
        );
    }
    terminal_key(&mut host, KeyCode::Enter).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(paint(&mut host).contains("Review answers"));
    assert_eq!(host.questions.pending().len(), 1);
    terminal_key(&mut host, KeyCode::Enter).await;
    let result = answers(wait);
    assert_eq!(result[0].labels, ["React"]);
    assert_eq!(result[1].labels, ["Auth", "Billing", "Search"]);
    assert_eq!(result[1].custom.as_deref(), Some("a"));
    assert_eq!(host.state.composer.text(), "draft kept");
    endpoint.shutdown();
}

#[tokio::test]
async fn question_all_ignores_unpainted_hidden_stale_modified_and_server_forms() {
    use opencode_integrations::mcp::{McpFormOrigin, McpTransport};
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let wait = ask_form(&mut host, session, question_args_two());
    paint(&mut host);
    terminal_key(&mut host, KeyCode::Enter).await;
    for case in [
        "initial", "short", "narrow", "paste", "alt", "focus", "resize", "epoch", "call", "server",
        "retired",
    ] {
        if case != "initial" {
            assert!(paint(&mut host).contains("a select all"));
        }
        let mut prior = None;
        let mut key = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        match case {
            "short" | "narrow" => {
                let (w, h) = if case == "short" { (110, 9) } else { (44, 30) };
                assert!(!super::fork_picker::draw(&mut host, w, h).contains("a select all"));
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("a".into())).await;
            }
            "alt" => key.modifiers = KeyModifiers::ALT,
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(43, 10)).await;
            }
            "epoch" => host.state.transcript_epoch = host.state.transcript_epoch.wrapping_add(1),
            "call" => {
                prior = Some(std::mem::take(
                    &mut host.state.pending_question.as_mut().unwrap().call_id,
                ))
            }
            "server" => {
                let modal = host.state.pending_question.as_mut().unwrap();
                modal.mcp = Some(McpFormOrigin {
                    server: "fixture".into(),
                    tool: "read".into(),
                    transport: McpTransport::Stdio,
                });
                assert!(modal.toggle_options_action().is_none());
            }
            "retired" => assert!(host.questions.abandon(wait.id())),
            _ => {}
        }
        host.handle_terminal_event(Event::Key(key)).await;
        let modal = host.state.pending_question.as_mut().unwrap();
        assert!(!modal.drafts[1].has_answer(), "{case}");
        assert_eq!(modal.index, 1);
        if let Some(id) = prior {
            modal.call_id = id;
        }
        modal.mcp = None;
    }
    assert!(host.questions.pending().is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
