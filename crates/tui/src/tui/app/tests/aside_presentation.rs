use super::*;
use crate::tui::app::tests::fork_picker::draw as paint_at;

async fn toggle(host: &mut Host) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('f'),
        KeyModifiers::CONTROL,
    )))
    .await;
}

#[tokio::test]
async fn alternate_side_view_keeps_the_editor_and_custom_close_protects_main_input() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(3);
        host.state.keymap = serde_json::from_str(
            r#"{"btw.toggle_fullscreen":"f5","btw.close":"f6","settings.open":"f5"}"#,
        )
        .unwrap();
        host.state.composer.set_text("MAIN_DRAFT");
        assert!(host.state.request_aside(false).is_empty());
        let narrow = paint_at(&mut host, 50, 10);
        assert!(narrow.contains("F5 Full screen"), "{narrow}");
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert!(paint_at(&mut host, 50, 10).contains("F5 Restore"));
        assert_eq!(
            (menu(&host).paint.width, menu(&host).paint.height),
            (50, 10)
        );
        let screen = draw(&mut host);
        assert!(screen.contains("F6 Close thread"));
        assert!(!screen.contains("MAIN_DRAFT"));
        host_type(&mut host, "private").await;
        host_key_plain(&mut host, KeyCode::Left).await;
        let cursor = menu(&host).cursor;
        toggle(&mut host).await;
        assert!(menu(&host).expanded);
        for n in [5, 6] {
            for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
                host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                    KeyCode::F(n),
                    KeyModifiers::NONE,
                    kind,
                )))
                .await;
                assert!(menu(&host).expanded);
            }
        }
        host_key_plain(&mut host, KeyCode::F(5)).await;
        assert!(draw(&mut host).contains("F5 Full screen"));
        assert_eq!(
            (menu(&host).paint.width, menu(&host).paint.height),
            (94, 30)
        );
        assert_eq!(menu(&host).cursor, cursor);
        assert_eq!(menu(&host).question.as_str(), "private");
        host.handle_terminal_event(Event::Key(KeyEvent::from(KeyCode::F(6))))
            .await;
        assert!(host.state.overlay.is_none() && host.state.picker_barrier);
        host.handle_terminal_event(Event::Key(KeyEvent::from(KeyCode::Enter)))
            .await;
        assert_eq!(host.state.composer.text(), "MAIN_DRAFT");
        assert!(host.active_job.is_none());
        assert!(draw(&mut host).contains("MAIN_DRAFT"));
        assert_eq!(sent(&host), 0);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn expanding_revokes_the_old_send_and_preserves_an_already_running_answer() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("PRIVATE_REPLY")]).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/btw PRIVATE_PROMPT").await;
    assert!(draw(&mut host).contains("Ctrl+F Full screen"));
    let ticket = host
        .state
        .handle_key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
            Instant::now(),
        )
        .pop()
        .unwrap();
    toggle(&mut host).await;
    assert!(!menu(&host).paint.visible);
    approve(&mut host).await;
    let frame = paint_at(&mut host, 168, 44);
    assert!(
        frame.contains("Ctrl+F Restore") && frame.contains("Ctrl+Y Send once"),
        "{frame}"
    );
    assert_eq!(
        (menu(&host).paint.width, menu(&host).paint.height),
        (168, 44)
    );
    host.execute_effect(ticket).await;
    assert!(matches!(menu(&host).phase, Phase::Review(_)));
    assert!(provider.turn_requests().is_empty());
    approve(&mut host).await;
    toggle(&mut host).await;
    assert!(matches!(menu(&host).phase, Phase::Waiting(..)));
    reply(&mut host).await;
    assert!(draw(&mut host).contains("PRIVATE_REPLY"));
    toggle(&mut host).await;
    let screen = draw(&mut host);
    assert!(screen.contains("Ctrl+F Restore") && screen.contains("PRIVATE_REPLY"));
    host.handle_terminal_event(Event::FocusLost).await;
    let hidden = draw(&mut host);
    assert!(!hidden.contains("PRIVATE_") && hidden.contains("Focus this terminal"));
    toggle(&mut host).await;
    host.handle_terminal_event(Event::FocusGained).await;
    assert!(draw(&mut host).contains("PRIVATE_REPLY"));
    assert!(menu(&host).expanded);
    assert_eq!(sent(&host), 0);
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn changing_side_width_never_transfers_partial_review_credit() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.transcript.push(TranscriptEntry::User {
        text: "long input ".repeat(180),
    });
    submit_draft(&mut host, "/btw verify pages").await;
    let paint = |h: &mut Host| paint_at(h, 111, 15);
    paint(&mut host);
    for _ in 0..32 {
        if menu(&host).paint.complete {
            break;
        }
        host_key_plain(&mut host, KeyCode::PageDown).await;
        paint(&mut host);
    }
    assert!(menu(&host).paint.complete && menu(&host).paint.offset > 0);
    toggle(&mut host).await;
    assert!(paint(&mut host).contains("PgDn to review"));
    assert_eq!(menu(&host).paint.offset, 0);
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(paint(&mut host).contains("Home to review"));
    approve(&mut host).await;
    assert!(matches!(menu(&host).phase, Phase::Review(_)));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
