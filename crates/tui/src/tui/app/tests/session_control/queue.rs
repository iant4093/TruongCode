use super::super::{excerpt, live_turns};
use super::*;
use tokio::sync::oneshot;

async fn setup(response: String) -> (TuiFixture, MockAnthropic, Host, Uuid, oneshot::Sender<()>) {
    let (arrived, request_started) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    let provider = MockAnthropic::start_with_gate(vec![response], Some((arrived, gate))).await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ON);
    let mut host = test_host(&fixture).await;
    let target = host.session_id;
    host.rename_session(target, "Earlier work".into());
    submit_draft(&mut host, "finish this before the other task").await;
    tokio::time::timeout(Duration::from_secs(8), request_started)
        .await
        .unwrap()
        .unwrap();
    host.state.composer.set_text("other tab draft");
    let source = live_turns::new_tab(&mut host).await;
    host.rename_session(source, "Source of request".into());
    provider.queue(tool_use_sse(
        "forward-after",
        "session_control",
        &json!({
            "action":"prompt","queue":true,"session_id":target,"text":FORWARD
        }),
    ));
    submit_draft(&mut host, "ask for a new turn later").await;
    host.state.composer.set_text("original tab draft");
    request(&mut host).await;
    excerpt::approval(&mut host).await;
    let review = paint(&mut host, 135, 48);
    for text in [
        "Wait up to 90 seconds",
        "finish successfully",
        "Start a new paid turn",
        "Earlier work",
        "/new\\n!echo literal request",
        &source.to_string(),
        &target.to_string(),
    ] {
        assert!(review.contains(text), "{text}: {review}");
    }
    assert!(!review.contains("other tab draft"));
    assert_eq!(provider.turn_requests().len(), 2);
    assert!(host.live_tabs[&target].handoff_wait.is_some());
    (fixture, provider, host, target, release)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_prompt_requires_approval_and_completion_in_either_order() {
    for finish_first in [true, false] {
        let (_fixture, provider, mut host, target, release) = setup(text_sse("prior answer")).await;
        let source = host.session_id;
        if finish_first {
            release.send(()).unwrap();
            live_turns::wait_for_tab(&mut host, target, false).await;
            assert_eq!(provider.turn_requests().len(), 2);
            host_key_plain(&mut host, KeyCode::Char('y')).await;
        } else {
            host_key_plain(&mut host, KeyCode::Char('y')).await;
            assert!(host.live_tabs[&target].state.queued().is_none());
            assert_eq!(provider.turn_requests().len(), 2);
            release.send(()).unwrap();
            live_turns::wait_for_tab(&mut host, target, false).await;
        }
        request(&mut host).await;
        assert_eq!(host.session_id, source);
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        live_turns::wait_for_tab(&mut host, target, false).await;
        let requests = provider.turn_requests();
        assert_eq!(requests.len(), 4);
        let forwarded = requests[2..]
            .iter()
            .find(|r| r.contains("prior answer"))
            .unwrap();
        assert!(forwarded.contains(&format!("Forwarded from chat {source}")));
        assert!(forwarded.contains("/new\\n!echo literal request"));
        assert!(!forwarded.contains("ask for a new turn later"));
        assert!(requests[2..]
            .iter()
            .any(|r| r.contains("Started a new turn in chat")));
        assert!(requests.iter().all(|r| !r.contains("tab draft")));
        let history = host.runtime.repository.load_messages(target).unwrap();
        assert_eq!(history.len(), 4);
        assert_eq!(history[1].role, Role::Assistant);
        assert!(
            matches!(history[2].parts.as_slice(),[MessagePart::Text{text}] if text.contains(FORWARD))
        );
        host.drain_events();
        assert_eq!(host.state.composer.text(), "original tab draft");
        host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
        assert_eq!(host.state.composer.text(), "other tab draft");
        provider.shutdown();
    }
}

#[tokio::test]
async fn completed_turn_cannot_grant_delivery_to_an_edited_or_replaced_recipient() {
    for change in [
        "history",
        "route",
        "policy",
        "credential",
        "owner",
        "directory",
        "rename",
    ] {
        let (f, provider, mut host, target, release) = setup(text_sse("prior answer")).await;
        release.send(()).unwrap();
        live_turns::wait_for_tab(&mut host, target, false).await;
        let repo = host.runtime.repository.clone();
        match change {
            "history" => {
                let mut prior = repo.load_messages(target).unwrap().remove(1);
                let initial = prior.clone();
                prior.parts = vec![MessagePart::Text {
                    text: "another edit".into(),
                }];
                repo.save_message(&prior).unwrap();
                repo.save_message(&initial).unwrap();
            }
            "route" => {
                repo.set_session_agent(target, Some("different")).unwrap();
                repo.set_session_agent(target, None).unwrap();
            }
            "policy" => f.write_global_config("terminal_session_control=false"),
            "credential" => f
                .paths
                .auth_store()
                .save_api_key("anthropic", "rotated-in-another-window")
                .unwrap(),
            "owner" => host.checkout_owner = Arc::new(()),
            "directory" => assert!(repo
                .set_manual_directory(target, &host.runtime.workspace_key, ".")
                .unwrap()),
            _ => host.rename_session(target, "renamed before approval".into()),
        }
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        request(&mut host).await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        assert!(host.live_tabs.is_empty(), "{change}");
        assert_eq!(provider.turn_requests().len(), 3, "{change}");
        assert!(
            !provider.turn_requests()[2].contains("Started a new turn in chat"),
            "{change}"
        );
        assert_eq!(repo.load_messages(target).unwrap().len(), 2, "{change}");
        provider.shutdown();
    }
}

#[tokio::test]
async fn cancelled_hidden_or_blocked_turn_cannot_consume_queued_handoff() {
    for change in ["cancel", "hide", "input", "deny", "source"] {
        let response = if change == "input" {
            tool_use_sse("needs-input", "question", &question_args_one())
        } else {
            text_sse("short initial reply")
        };
        let (_f, provider, mut host, target, release) = setup(response).await;
        let source = host.session_id;
        let repo = host.runtime.repository.clone();
        host_key_plain(
            &mut host,
            if change == "deny" {
                KeyCode::Esc
            } else {
                KeyCode::Char('y')
            },
        )
        .await;
        if change == "hide" {
            // As in the real event loop, process PermissionResolved before
            // sending navigation. A pending approval owns all keyboard input.
            tokio::time::timeout(Duration::from_secs(8), async {
                while host.state.pending_permission.is_some() {
                    let event = host.events.recv().await.unwrap();
                    host.handle_agent_event(event);
                }
            })
            .await
            .unwrap();
            assert!(host.state.tab_switch_ready());
            host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
            assert_eq!(host.session_id, target);
            assert!(host.handoff_wait.is_none());
            host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
            assert_eq!(host.session_id, source);
        } else if change == "cancel" {
            host.live_tabs.get_mut(&target).unwrap().cancel_turn();
        } else if change == "source" {
            host.cancel_turn();
        }
        let _ = release.send(());
        live_turns::wait_for_tab(&mut host, target, change == "input").await;
        if change == "input" {
            assert!(host.live_tabs[&target].handoff_wait.is_none());
            assert!(host.live_tabs[&target].state.pending_question.is_some());
        }
        let result = next_turn(&mut host).await;
        if change == "source" {
            assert_eq!(result.reason, TurnStopReason::Cancelled);
        } else {
            assert_eq!(result.reason, TurnStopReason::Completed, "{change}");
        }
        assert!(
            provider
                .turn_requests()
                .iter()
                .all(|r| !r.contains("Started a new turn in chat")
                    && !r.contains("Forwarded from chat")),
            "{change}"
        );
        assert!(!repo.load_messages(target).unwrap().iter().any(|message|
            matches!(message.parts.as_slice(),[MessagePart::Text{text}] if text.contains(FORWARD))),"{change}");
        host.cancel_live_tabs();
        provider.shutdown();
    }
}
