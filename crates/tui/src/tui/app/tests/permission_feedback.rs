use super::*;
use opencode_core::permission::{PermissionAction, PermissionRequest, PermissionRequester};

pub(super) type Response = tokio::task::JoinHandle<(PermissionDecision, Option<String>)>;

pub(super) async fn key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}
async fn clear(host: &mut Host) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('u'),
        KeyModifiers::CONTROL,
    )))
    .await;
}
async fn paste(host: &mut Host, text: &str) {
    host.handle_terminal_event(Event::Paste(text.into())).await;
}
pub(super) fn draw(host: &mut Host) -> String {
    fork_picker::draw(host, 88, 20)
}

pub(super) async fn start(host: &mut Host, tool: bool) -> Response {
    host.active_job = Some(42);
    host.state.busy = true;
    host.state.composer.set_text("unsent draft");
    let request = PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Edit,
        target: "draft.rs".into(),
        description: None,
    };
    let id = request.id;
    let engine = host.runtime.permission_engine.clone();
    let wait = tokio::spawn(async move {
        if tool {
            let (decision, note) = engine.request_for_tool(request).await.unwrap();
            (decision, note.map(|n| n.as_str().to_owned()))
        } else {
            (engine.request(request).await.unwrap(), None)
        }
    });
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let event = host.events.recv().await.unwrap();
            let ours = matches!(&event,AgentEvent::PermissionRequested{request} if request.id==id);
            host.handle_agent_event(event);
            if ours {
                break;
            }
        }
    })
    .await
    .unwrap();
    wait
}
async fn begin(host: &mut Host) -> Response {
    let reply = start(host, true).await;
    key(host, KeyCode::Char('r')).await;
    assert!(host.state.permission_note.is_none());
    let page = draw(host);
    assert!(page.contains("R Deny with note"), "{page}");
    key(host, KeyCode::Char('r')).await;
    let page = draw(host);
    assert!(
        page.contains("Saved in chat") && !page.contains("allow once"),
        "{page}"
    );
    reply
}
pub(super) async fn finish(wait: Response) -> (PermissionDecision, Option<String>) {
    tokio::time::timeout(Duration::from_secs(4), wait)
        .await
        .unwrap()
        .unwrap()
}
pub(super) async fn fixture() -> (MockAnthropic, TuiFixture, Host) {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nedit='ask'\n");
    let host = test_host(&fixture).await;
    (provider, fixture, host)
}

#[tokio::test]
async fn permission_note_keeps_approval_keys_literal_and_needs_a_fresh_visible_review() {
    let (provider, _fixture, mut host) = fixture().await;
    let reply = begin(&mut host).await;
    for c in "yanr".chars() {
        key(&mut host, KeyCode::Char(c)).await;
    }
    paste(&mut host, " 資x").await;
    key(&mut host, KeyCode::Left).await;
    key(&mut host, KeyCode::Delete).await;
    key(&mut host, KeyCode::Backspace).await;
    paste(&mut host, "see résumé").await;
    key(&mut host, KeyCode::Enter).await;
    assert!(!reply.is_finished());
    assert!(!format!("{:?}", host.state.permission_note).contains("résumé"));
    assert!(draw(&mut host).contains("yanr see résumé"));
    host.handle_terminal_event(Event::Resize(24, 7)).await;
    key(&mut host, KeyCode::Enter).await;
    assert!(fork_picker::draw(&mut host, 24, 7).contains("Resize"));
    key(&mut host, KeyCode::Enter).await;
    assert!(!reply.is_finished());
    draw(&mut host);
    host.handle_terminal_event(Event::FocusLost).await;
    assert!(!draw(&mut host).contains("résumé"));
    paste(&mut host, "bad").await;
    host.handle_terminal_event(Event::FocusGained).await;
    key(&mut host, KeyCode::Enter).await;
    assert!(!reply.is_finished());
    assert!(draw(&mut host).contains("Enter Deny and send"));
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(
        finish(reply).await,
        (PermissionDecision::Deny, Some("yanr see résumé".into()))
    );
    assert_eq!(host.state.composer.text(), "unsent draft");
    provider.shutdown();
}

#[tokio::test]
async fn permission_note_rejects_invalid_paste_oversize_clipping_and_saved_keys() {
    let (provider, fixture, mut host) = fixture().await;
    let reply = begin(&mut host).await;
    for input in ["ok\nallow", "a\u{202e}b", "❄".repeat(171).as_str()] {
        paste(&mut host, "FIRST").await;
        paste(&mut host, input).await;
        assert!(draw(&mut host).contains("Ctrl+U"));
        key(&mut host, KeyCode::Enter).await;
        assert!(!reply.is_finished());
        clear(&mut host).await;
    }
    paste(&mut host, &"w".repeat(512)).await;
    let small = fork_picker::draw(&mut host, 42, 8);
    assert!(
        small.contains("Shorten") && !small.contains("Deny and send"),
        "{small}"
    );
    key(&mut host, KeyCode::Enter).await;
    assert!(!reply.is_finished());
    clear(&mut host).await;
    paste(&mut host, "blocked-test-value").await;
    draw(&mut host);
    fixture
        .paths
        .auth_store()
        .save_api_key("anthropic", "blocked-test-value")
        .unwrap();
    key(&mut host, KeyCode::Enter).await;
    let page = draw(&mut host);
    assert!(page.contains("Cannot send safely") && !page.contains("blocked-test-value"));
    assert!(!reply.is_finished());
    key(&mut host, KeyCode::Esc).await;
    key(&mut host, KeyCode::Char('y')).await;
    key(&mut host, KeyCode::Char('n')).await;
    assert!(!reply.is_finished());
    assert!(draw(&mut host).contains("permission required"));
    key(&mut host, KeyCode::Esc).await;
    assert_eq!(finish(reply).await, (PermissionDecision::Deny, None));
    provider.shutdown();
}

#[tokio::test]
async fn permission_note_stays_closed_after_a_job_request_or_owner_changes() {
    for changed in ["job", "session", "target", "cancel", "resolved"] {
        let (provider, _fixture, mut host) = fixture().await;
        let reply = begin(&mut host).await;
        paste(&mut host, "FIRST_OWNER").await;
        draw(&mut host);
        let request = host.state.pending_permission.as_ref().unwrap().request.id;
        match changed {
            "job" => host.active_job = Some(43),
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "target" => {
                host.state
                    .pending_permission
                    .as_mut()
                    .unwrap()
                    .request
                    .target = "next".into()
            }
            "cancel" => host.state.cancelling = true,
            _ => {
                assert!(
                    host.runtime
                        .permission_engine
                        .respond(request, PermissionDecision::Deny)
                        .await
                );
            }
        }
        key(&mut host, KeyCode::Enter).await;
        let page = draw(&mut host);
        assert!(
            page.contains("Request closed") && !page.contains("FIRST_OWNER"),
            "{changed} {page}"
        );
        for c in "yan".chars() {
            key(&mut host, KeyCode::Char(c)).await;
        }
        assert_eq!(host.state.composer.text(), "unsent draft");
        if changed != "resolved" {
            assert!(!reply.is_finished());
            assert!(
                host.runtime
                    .permission_engine
                    .respond(request, PermissionDecision::Deny)
                    .await
            );
        }
        assert_eq!(finish(reply).await, (PermissionDecision::Deny, None));
        provider.shutdown();
    }
}

#[tokio::test]
async fn permission_note_never_offered_to_standalone_permission_requests() {
    let (provider, _fixture, mut host) = fixture().await;
    let reply = start(&mut host, false).await;
    assert!(!draw(&mut host).contains("Deny with note"));
    key(&mut host, KeyCode::Char('r')).await;
    assert!(host.state.permission_note.is_none());
    assert!(!reply.is_finished());
    key(&mut host, KeyCode::Char('n')).await;
    assert_eq!(finish(reply).await, (PermissionDecision::Deny, None));
    provider.shutdown();
}
