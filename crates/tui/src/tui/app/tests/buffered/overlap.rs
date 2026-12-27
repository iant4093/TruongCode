//! The active editor owns keys. A queued request has no authority to
//! adopt its input or advertise a different confirmation shortcut.
use super::*;
use crate::secrets::{SecretRequestOutcome, SecretRequestWait};
use opencode_core::{PermissionAction, PermissionRequest};

const NAME: &str = "SYNTHETIC_WAITING_REQUEST";

fn secret(host: &mut Host) -> SecretRequestWait {
    let wait = host
        .secrets
        .ask(
            host.session_id,
            "local-test".into(),
            host.runtime.workspace_root.clone(),
            crate::secrets::validate_secret_request(NAME, Some("Fixture purpose only"), None)
                .unwrap(),
        )
        .unwrap();
    pump_secret_events(host);
    wait
}

fn skipped(wait: crate::questions::QuestionWait) {
    assert!(matches!(
        wait.into_receiver().1.try_recv().unwrap(),
        crate::questions::QuestionOutcome::Skipped
    ));
}

#[tokio::test]
async fn a_delegated_question_waits_for_an_edited_masked_field_even_after_erasure() {
    let provider = MockAnthropic::start().await;
    for edit in ["paste", "typed", "erased", "scope"] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        prepare_queue_job(&mut host);
        host.state.composer.set_text("ordinary draft");
        let child = Uuid::new_v4();
        host.turn_children.insert(child);
        let credential = secret(&mut host);
        assert!(paint(&mut host).contains(NAME));
        match edit {
            "paste" => {
                host.handle_terminal_event(Event::Paste("synthetic".into()))
                    .await;
            }
            "typed" => terminal_key(&mut host, KeyCode::Char('x')).await,
            "erased" => {
                terminal_key(&mut host, KeyCode::Char('x')).await;
                terminal_key(&mut host, KeyCode::Backspace).await;
            }
            _ => {
                for _ in 0..2 {
                    terminal_key(&mut host, KeyCode::Tab).await;
                }
            }
        }
        paint(&mut host);
        let form = ask_form(&mut host, child, question_args_one());
        assert!(host.state.pending_question.is_none(), "{edit}");
        assert_eq!(host.state.question_backlog.front().unwrap().id, form.id());
        let shown = paint(&mut host);
        assert!(
            shown.contains("1 waiting") && shown.contains(NAME) && !shown.contains("Which area"),
            "{shown}"
        );
        host.handle_terminal_event(Event::Paste("synthetic-tail".into()))
            .await;
        let shown = paint(&mut host);
        let field = host.state.pending_secret.as_ref().unwrap();
        assert!(field.value.ends_with("synthetic-tail"));
        assert!(
            !shown.contains("synthetic-tail") && !format!("{field:?}").contains("synthetic-tail")
        );
        terminal_key(&mut host, KeyCode::Esc).await;
        pump_secret_events(&mut host);
        assert!(matches!(
            credential.into_receiver().1.try_recv().unwrap(),
            SecretRequestOutcome::Skipped
        ));
        assert!(host.awaiting_confirmation_frame());
        terminal_key(&mut host, KeyCode::Enter).await;
        let current = paint(&mut host);
        assert!(
            current.contains("Which area")
                && !current.contains(NAME)
                && !current.contains("synthetic-tail"),
            "{current}"
        );
        let modal = host.state.pending_question.as_ref().unwrap();
        assert_eq!(modal.question_id, form.id());
        assert!(modal.draft().unwrap().selected.is_empty() && !modal.submitting);
        terminal_key(&mut host, KeyCode::Esc).await;
        pump_question_events(&mut host);
        skipped(form);
        assert_eq!(host.state.composer.text(), "ordinary draft");
        assert!(stored_secret(&host, NAME).is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn foreground_form_hides_inactive_editor_and_child_allow_once_requires_its_own_visible_request(
) {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(30);
        prepare_queue_job(&mut host);
        let child = Uuid::new_v4();
        host.turn_children.insert(child);
        let session = host.session_id;
        host.state.composer.set_text("keep typing");
        let credential = secret(&mut host);
        assert!(paint(&mut host).contains("Enter save"));
        let form = ask_form(&mut host, session, question_args_one());
        let request = PermissionRequest {
            session_id: child,
            id: Uuid::new_v4(),
            action: PermissionAction::Read,
            target: "synthetic-child.rs".into(),
            description: None,
        };
        let engine = host.runtime.permission_engine.clone();
        let wait = super::super::permission_pointer::pending(&mut host, request.clone()).await;
        let shown = paint(&mut host);
        assert!(
            shown.contains("Which area") && shown.contains("2 waiting"),
            "{shown}"
        );
        for hidden in [
            NAME,
            "Fixture purpose",
            "Enter save",
            "synthetic-child.rs",
            "allow once",
        ] {
            assert!(!shown.contains(hidden), "{shown}");
        }
        terminal_key(&mut host, KeyCode::Esc).await;
        pump_question_events(&mut host);
        skipped(form);
        terminal_key(&mut host, KeyCode::Enter).await;
        let shown = paint(&mut host);
        assert!(
            shown.contains(NAME) && shown.contains("1 waiting") && !shown.contains("allow once"),
            "{shown}"
        );
        assert!(engine.is_prompt_pending(request.id));
        terminal_key(&mut host, KeyCode::Esc).await;
        pump_secret_events(&mut host);
        assert!(matches!(
            credential.into_receiver().1.try_recv().unwrap(),
            SecretRequestOutcome::Skipped
        ));
        terminal_key(&mut host, KeyCode::Char('y')).await;
        assert!(engine.is_prompt_pending(request.id));
        let shown = paint(&mut host);
        assert!(
            shown.contains("subagent permission") && shown.contains("synthetic-child.rs"),
            "{shown}"
        );
        host.handle_terminal_event(Event::Resize(105, 31)).await;
        terminal_key(&mut host, KeyCode::Char('y')).await;
        assert!(engine.is_prompt_pending(request.id));
        let shown = fork_picker::draw(&mut host, 105, 31);
        assert!(shown.contains("allow once"));
        terminal_key(&mut host, KeyCode::Char('y')).await;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(4), wait)
                .await
                .unwrap()
                .unwrap(),
            PermissionDecision::Allow
        );
        assert_eq!(host.state.composer.text(), "keep typing");
        assert!(stored_secret(&host, NAME).is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn withdrawn_alerts_cannot_resurface_after_the_current_editor_closes() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let wait = secret(&mut host);
    let original = host.secrets.pending().remove(0);
    assert!(paint(&mut host).contains(NAME));
    terminal_key(&mut host, KeyCode::Char('x')).await;
    let stale = ask_form(&mut host, session, question_args_one());
    assert_eq!(host.state.question_backlog.len(), 1);
    assert!(host.questions.abandon(stale.id()));
    pump_question_events(&mut host);
    assert!(host.state.question_backlog.is_empty());
    assert!(host.secrets.abandon(wait.id()));
    pump_secret_events(&mut host);
    host.handle_secret_event(SecretRequestEvent::Requested(original));
    assert!(host.state.pending_secret.is_none() && host.state.pending_question.is_none());
    assert!(!paint(&mut host).contains(NAME));

    // Cancelling the turn drops the edited field and its deferred form together.
    prepare_queue_job(&mut host);
    let _credential = secret(&mut host);
    terminal_key(&mut host, KeyCode::Char('x')).await;
    let _question = ask_form(&mut host, session, question_args_one());
    assert_eq!(host.state.question_backlog.len(), 1);
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    )))
    .await;
    pump_question_events(&mut host);
    pump_secret_events(&mut host);
    assert!(host.state.pending_secret.is_none() && host.state.pending_question.is_none());
    assert!(host.state.question_backlog.is_empty() && host.state.secret_backlog.is_empty());
    assert!(host.questions.pending().is_empty() && host.secrets.pending().is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
