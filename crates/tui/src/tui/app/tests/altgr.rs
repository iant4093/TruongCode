//! Win32 exposes AltGr text as printable Char events with Ctrl and Alt set.
use super::*;

async fn altgr(host: &mut Host, ch: char, windows: bool) {
    let shift = if ch.is_uppercase() {
        KeyModifiers::SHIFT
    } else {
        KeyModifiers::NONE
    };
    assert!(
        host.handle_platform_event(
            Event::Key(KeyEvent::new(
                KeyCode::Char(ch),
                shift | KeyModifiers::CONTROL | KeyModifiers::ALT,
            )),
            windows
        )
        .await
    );
}

#[tokio::test]
async fn win32_altgr_keeps_the_layouts_character_and_uses_the_focused_editor() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    // German AltGr+Q, programming punctuation and Polish letters,
    // including Shift+AltGr. The key code already contains the result.
    let input = "@{[]}\\|~€ąćęłńóśźżŁŚŻ";
    for ch in input.chars() {
        altgr(&mut host, ch, true).await;
    }
    assert_eq!(host.state.composer.text(), input);
    assert!(host.state.overlay.is_none());
    assert_eq!(host.session_id, source);
    host.state.session_id = Some(Uuid::new_v4());
    altgr(&mut host, 'ę', true).await;
    host.state.session_id = Some(source);
    assert_eq!(host.state.composer.text(), input);
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    altgr(&mut host, 'Ł', true).await;
    assert!(matches!(&host.state.overlay, Overlay::Palette(menu) if menu.query == "Ł"));
    assert_eq!(host.state.composer.text(), input);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.composer.clear();
    for ch in input.chars() {
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Char(ch),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        )))
        .await;
    }
    assert_eq!(
        host.state.composer.text(),
        if cfg!(windows) { input } else { "" }
    );
    assert!(host
        .runtime
        .repository
        .load_messages(source)
        .unwrap()
        .is_empty());
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn win32_question_text_only_reaches_the_owned_custom_answer() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let child = Uuid::new_v4();
    host.active_job = Some(8);
    host.turn_children.insert(child);
    host.state.composer.set_text("private draft");
    let questions: Vec<crate::questions::QuestionPrompt> =
        serde_json::from_value(question_args_one()["questions"].clone()).unwrap();
    let _wait = host
        .questions
        .ask(
            child,
            "fixture".into(),
            crate::questions::validate_questions(&questions).unwrap(),
        )
        .unwrap();
    pump_question_events(&mut host);
    altgr(&mut host, '€', true).await;
    assert!(host
        .state
        .pending_question
        .as_ref()
        .unwrap()
        .draft()
        .unwrap()
        .custom_text()
        .is_empty());
    for code in [KeyCode::Up, KeyCode::Enter] {
        host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
            .await;
    }
    for ch in "@łŻ".chars() {
        altgr(&mut host, ch, true).await;
    }
    host.turn_children.remove(&child);
    altgr(&mut host, '?', true).await;
    let form = host.state.pending_question.as_ref().unwrap();
    assert_eq!(form.draft().unwrap().custom_text(), "@łŻ");
    assert!(form.editing_custom && !form.submitting);
    assert_eq!(host.questions.pending().len(), 1);
    assert_eq!(host.state.composer.text(), "private draft");
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn win32_masked_text_stays_private_and_does_not_follow_a_changed_destination() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let name = "SYNTHETIC_REQUEST";
    let _wait = host
        .secrets
        .ask(
            host.session_id,
            "fixture".into(),
            host.runtime.workspace_root.clone(),
            crate::secrets::validate_secret_request(name, None, None).unwrap(),
        )
        .unwrap();
    pump_secret_events(&mut host);
    for ch in "@łŻ".chars() {
        altgr(&mut host, ch, true).await;
    }
    let screen = fork_picker::draw(&mut host, 105, 28);
    assert!(screen.contains(name) && !screen.contains("@łŻ"));
    host.state.pending_secret.as_mut().unwrap().name = "OTHER".into();
    altgr(&mut host, '?', true).await;
    let modal = host.state.pending_secret.as_ref().unwrap();
    assert_eq!(modal.value, "@łŻ");
    assert!(!modal.submitting);
    assert!(host.state.composer.is_empty() && provider.turn_requests().is_empty());
}

#[tokio::test]
async fn win32_text_in_a_rename_does_not_activate_the_chat_or_edit_its_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let stored = host.runtime.repository.get_session(id).unwrap().unwrap();
    host.state.composer.set_text("private draft");
    host_key(&mut host, KeyCode::Char('l'), KeyModifiers::CONTROL).await;
    host_key_plain(&mut host, KeyCode::F(2)).await;
    for ch in "łŻ@".chars() {
        altgr(&mut host, ch, true).await;
    }
    let Overlay::Sessions {
        action: crate::tui::sessions::SessionAction::Rename { editor, .. },
        ..
    } = &host.state.overlay
    else {
        panic!("expected rename field");
    };
    assert!(editor.text().ends_with("łŻ@"));
    assert_eq!(host.session_id, id);
    assert_eq!(
        host.runtime.repository.get_session(id).unwrap().unwrap(),
        stored
    );
    assert_eq!(host.state.composer.text(), "private draft");
    assert!(provider.turn_requests().is_empty());
}
