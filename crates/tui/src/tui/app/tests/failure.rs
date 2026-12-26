use super::*;
use super::{
    fork_picker::draw,
    live_turns::{new_tab, wait_for_tab},
};
use crossterm::event::{
    MouseButton::Left,
    MouseEvent,
    MouseEventKind::{Down, Up},
};

async fn fail(host: &mut Host, detail: &str) {
    let event = Background::Turn {
        job_id: host.job_seq,
        result: Err(AgentError::Storage(detail.to_owned())),
    };
    host.handle_background(event).await;
}

#[tokio::test]
async fn a_live_failure_surfaces_once_without_stealing_the_draft_or_replacing_the_error() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        prepare_queue_job(&mut host);
        if mini {
            host.options.mini_replay = Some(0);
        } else {
            host.state.live_tab_job = host.active_job;
        }
        host.state.composer.set_text("waiting draft");
        fail(&mut host, "The provider returned an error.").await;
        let screen = draw(&mut host, 106, 22);
        assert!(screen.contains("Session failed"), "{screen}");
        assert_eq!(
            screen.matches("The provider returned an error.").count(),
            2,
            "{screen}"
        );
        let notice = host.state.failure.as_ref().unwrap();
        assert!(notice.painted.is_none());
        assert!(!screen.contains("Open · "));
        host.open_sessions();
        assert!(!draw(&mut host, 106, 22).contains("Session failed"));
        host.state.close_overlay();
        host.state.failure.as_mut().unwrap().until = Instant::now();
        let after = draw(&mut host, 106, 22);
        assert!(!after.contains("Session failed"));
        assert_eq!(after.matches("The provider returned an error.").count(), 1);
        assert_eq!(host.state.composer.text(), "waiting draft");
        assert!(provider.turn_requests().is_empty());
    }
    provider.shutdown();
}

#[tokio::test]
async fn failure_row_requires_a_real_current_turn_and_safe_detail() {
    let provider = MockAnthropic::start().await;
    for case in [
        "removed", "cancel", "success", "denied", "owner", "history", "worker", "secret", "bidi",
        "escape", "long",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        prepare_queue_job(&mut host);
        host.state.live_tab_job = host.active_job;
        match case {
            "success" => {
                host.handle_background(synthetic_turn(&host, TurnStopReason::Completed))
                    .await
            }
            "cancel" => {
                host.turn_runner.as_ref().unwrap().cancel();
                fail(&mut host, "cancelled").await;
            }
            "denied" => {
                host.runtime.permission_tracker.record_denial();
                fail(&mut host, "denied").await;
            }
            "removed" => {
                host.runtime
                    .repository
                    .set_session_archived(host.session_id, true)
                    .unwrap();
                fail(&mut host, "private").await;
            }
            "owner" => {
                host.state.session_id = None;
                fail(&mut host, "other").await;
            }
            "history" => {
                host.options.mini_scrollback = true;
                fail(&mut host, "hidden").await;
            }
            "worker" => {
                host.state.worker_parent = Some(Uuid::new_v4());
                fail(&mut host, "worker").await;
            }
            detail => {
                let message = match detail {
                    "secret" => "authorization: never print".into(),
                    "bidi" => "never\u{202e}display".into(),
                    "escape" => "\x1b[2J".into(),
                    _ => "abcdef".repeat(4096),
                };
                fail(&mut host, &message).await;
                assert!(host.state.failure.is_some(), "{case}");
                assert!(host.safe_failure_detail().is_none(), "{case}");
                continue;
            }
        }
        assert!(host.state.failure.is_none(), "{case}");
    }
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_from_hidden_failure_uses_the_painted_slot_and_preserves_both_chats() {
    for case in [
        "open", "resize", "expired", "focus", "archived", "closed", "modified",
    ] {
        let provider=MockAnthropic::start_scripted(vec![sse("error",json!({"type":"error","error":{"type":"invalid_request_error","message":"hidden failure details"}}))]).await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let source = host.session_id;
        host.state.view.mouse_capture = true;
        submit_draft(&mut host, "let this fail").await;
        let owner = new_tab(&mut host).await;
        wait_for_tab(&mut host, source, false).await;
        host.state.composer.set_text("unsent on the other tab");
        let screen = draw(&mut host, 103, 24);
        assert!(
            screen.contains("Session failed · Tab 1") && screen.contains(" Open · "),
            "{case} {screen}"
        );
        assert!(!screen.contains("hidden failure details") && !screen.contains("let this fail"));
        let narrow = draw(&mut host, 21, 12);
        assert!(
            narrow.contains("Session failed") && narrow.contains("Open"),
            "{narrow}"
        );
        assert!(host.state.failure.as_ref().unwrap().painted.is_none());
        draw(&mut host, 103, 24);
        let button = host.state.failure.as_ref().unwrap().painted.unwrap().button;
        let click = |kind| {
            Event::Mouse(MouseEvent {
                kind,
                column: button.x + 1,
                row: button.y,
                modifiers: if case == "modified" {
                    KeyModifiers::ALT
                } else {
                    KeyModifiers::NONE
                },
            })
        };
        host.handle_terminal_event(click(Down(Left))).await;
        assert_eq!(host.session_id, owner);
        match case {
            "resize" => {
                host.handle_terminal_event(Event::Resize(80, 22)).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "expired" => host.state.failure.as_mut().unwrap().until = Instant::now(),
            "archived" => {
                host.runtime
                    .repository
                    .set_session_archived(source, true)
                    .unwrap();
            }
            "closed" => host.state.tabs.close(source),
            _ => {}
        }
        draw(&mut host, 103, 24);
        host.handle_terminal_event(click(Up(Left))).await;
        if case == "open" {
            assert_eq!(host.session_id, source);
            assert!(!draw(&mut host, 103, 24).contains("Session failed"));
            assert!(host.state.composer.text().is_empty());
            host.tab_action(source, crate::tui::state::TabAction::Select(owner))
                .await;
        }
        assert_eq!(host.session_id, owner, "{case}");
        assert_eq!(host.state.composer.text(), "unsent on the other tab");
        assert_eq!(provider.turn_requests().len(), 1);
        provider.shutdown();
    }
}
