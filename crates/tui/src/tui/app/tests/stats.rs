use super::*;
use crate::tui::stats::{Period, Status, View};
use crossterm::event::MouseEventKind;
use opencode_core::permission::{PermissionAction, PermissionRequest};

fn view(host: &Host) -> &View {
    let Overlay::Stats(view) = &host.state.overlay else {
        panic!("expected workspace statistics")
    };
    view
}

async fn next_stats(host: &mut Host) -> Background {
    let result = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Background::Stats { .. }));
    result
}

fn render_at(host: &mut Host, width: u16, height: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|f| render::draw_interactive(f, &mut host.state))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[tokio::test]
async fn workspace_statistics_cover_workers_and_activity_but_hide_messages_and_foreign_scopes() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let parent = saved_session(&host, "private title", None);
    let worker = saved_session(&host, "private worker", Some(parent.id));
    let db = host.runtime.repository.clone();
    let other = db
        .create_session(&NewSession::new("/other", "test-model"))
        .unwrap();
    let now = opencode_core::now_millis();
    for (id, days) in [
        (parent.id, 1),
        (worker.id, 2),
        (parent.id, 8),
        (other.id, 0),
    ] {
        db.save_message(&Message::new(
            id,
            Role::Assistant,
            vec![
                MessagePart::text("private reply"),
                MessagePart::tool_call("private-id", "read", json!({"file":"private input"})),
                MessagePart::step_meta("test-model", 10, 5, 4, 1, 0.01),
            ],
            now - crate::cli::stats::DAY * days,
        ))
        .unwrap();
    }
    submit_draft(&mut host, "/stats 7").await;
    assert!(matches!(view(&host).status, Status::Loading));
    assert!(rendered_screen(&host.state).contains("Gathering workspace statistics"));
    let event = next_stats(&mut host).await;
    host.handle_background(event).await;
    let screen = rendered_screen(&host.state);
    for expected in [
        "Workspace statistics · 7 days",
        "40 tokens",
        "Sessions 1",
        "Workers 1",
        "Active days 2",
        "Best streak 2 days",
        "Tool calls 2",
        "Tool outcomes · 2 unfinished",
        "read · 2 · 2 unfinished",
        "Reported input 20",
        "Cache 8 read · 2 written",
        "Recorded estimate $0.02000",
        "test-model · 2 steps",
        "read · 2",
        "Mon",
        "Sun",
    ] {
        assert!(
            screen.contains(expected),
            "{expected} missing from {screen}"
        );
    }
    assert!(
        !screen.contains("private")
            && !screen.contains("tui-test-key")
            && !screen.contains(&host.runtime.workspace_key)
    );
    assert!(!format!("{:?}", host.state.overlay).contains("test-model"));
    let top = render_at(&mut host, 24, 8);
    host_key_plain(&mut host, KeyCode::PageDown).await;
    assert!(view(&host).offset > 0);
    assert_ne!(render_at(&mut host, 24, 8), top);
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(render_at(&mut host, 24, 8).contains("read · 2"));
    host_key_plain(&mut host, KeyCode::Home).await;
    assert_eq!(view(&host).offset, 0);
    host.state.handle_mouse(MouseEventKind::ScrollDown);
    assert_eq!(view(&host).offset, 1);
    for (width, height) in [(1, 1), (12, 3), (120, 48)] {
        render_at(&mut host, width, height);
    }
    assert_eq!(view(&host).offset, 0);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
    assert!(db.load_messages(host.session_id).unwrap().is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn tool_reliability_uses_completed_calls_and_groups_unrecognized_tool_names() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let db = host.runtime.repository.clone();
    let now = opencode_core::now_millis();
    for (name, failed) in [
        ("read", false),
        ("read", true),
        ("private-tool", false),
        ("private-another", true),
    ] {
        db.save_message(&Message::new(
            session,
            Role::Assistant,
            vec![MessagePart::tool_call(
                "private-id",
                name,
                json!({"file":"private-input"}),
            )],
            now,
        ))
        .unwrap();
        db.save_message(&Message::new(
            session,
            Role::Tool,
            vec![MessagePart::tool_result(
                "private-id",
                name,
                "private-result",
                failed,
                false,
            )],
            now,
        ))
        .unwrap();
    }
    submit_draft(&mut host, "/stats all").await;
    let event = next_stats(&mut host).await;
    host.handle_background(event).await;
    let screen = render_at(&mut host, 120, 48);
    assert!(
        screen.contains("Tool outcomes · 2 succeeded · 2 failed · 0 unfinished · 50.0% success"),
        "{screen}"
    );
    for label in ["read", "Other tools"] {
        assert!(
            screen.contains(&format!(
                "{label} · 2 · 1 succeeded · 1 failed · 0 unfinished · 50.0% success"
            )),
            "{screen}"
        );
    }
    assert!(!screen.contains("private-"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn range_changes_drop_late_results_and_stats_preserve_the_draft_on_preemption() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    fixture.write_workspace_file("keep.pdf", "%PDF-1.7\nbody\n%%EOF");
    submit_draft(&mut host, "/attach keep.pdf").await;
    host.state.composer.set_text("private draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("stats");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(view(&host).period, Period::Year);
    let old = next_stats(&mut host).await;
    host_key_plain(&mut host, KeyCode::Right).await;
    assert_eq!(view(&host).period, Period::All);
    host.handle_background(old).await;
    assert!(matches!(view(&host).status, Status::Loading));
    let active = next_stats(&mut host).await;
    host.handle_background(active).await;
    let screen = rendered_screen(&host.state);
    assert!(screen.contains("No saved activity"));
    assert!(!screen.contains("private draft") && !screen.contains("keep.pdf"));
    host.state.handle_paste("private paste");
    host.execute_effect(Effect::SendPrompt("stale".into()))
        .await;
    host_key_plain(&mut host, KeyCode::Char('r')).await;
    let old = next_stats(&mut host).await;
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "private path".into(),
        description: None,
    });
    host.handle_background(old).await;
    assert!(host.state.overlay.is_none() && host.state.pending_permission.is_some());
    assert_eq!(host.state.composer.text(), "private draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(host.state.has_files());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn stats_reject_stale_scopes_retry_failed_reads_and_cancel_queued_work_on_close() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let effects = host.state.open_stats("today", false);
    let [Effect::ReadStats(id)] = effects.as_slice() else {
        panic!("expected stats")
    };
    assert!(host
        .state
        .stats_reader(&host.runtime, Uuid::new_v4(), *id)
        .is_none());
    let root = host.state.workspace_root.clone();
    host.state.workspace_root = root.join("different");
    assert!(host
        .state
        .stats_reader(&host.runtime, host.session_id, *id)
        .is_none());
    host.state.workspace_root = root;
    let read = host
        .state
        .stats_reader(&host.runtime, host.session_id, *id)
        .unwrap();
    assert!(host
        .state
        .stats_reader(&host.runtime, host.session_id, *id)
        .is_none());
    host.state
        .stats_loaded(&host.runtime, host.session_id, *id, None);
    assert!(rendered_screen(&host.state).contains("Press r to retry"));
    host_key_plain(&mut host, KeyCode::Char('r')).await;
    assert!(
        read().is_none(),
        "previous queued scan should have been cancelled"
    );
    let event = next_stats(&mut host).await;
    host.handle_background(event).await;
    assert!(matches!(view(&host).status, Status::Ready(_)));
    host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert!(host.state.overlay.is_none() && !host.state.quit_armed);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn stats_slash_rejects_invalid_filters_and_yields_to_a_custom_command() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    for input in ["/stats 0", "/stats ../secret", "/stats 14\n"] {
        host.state.composer.set_text(input);
        assert!(host.state.typed_navigation().unwrap().is_empty());
        assert_eq!(host.state.composer.text(), input);
        assert!(!host.state.overlay.is_modal());
    }
    host.state.composer.clear();
    submit_draft(&mut host, "/stats").await;
    assert_eq!(view(&host).period, Period::Year);
    let event = next_stats(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.handle_background(event).await;
    assert!(host.state.overlay.is_none());
    fixture.write_command(
        "stats",
        "---\ndescription: My report\n---\ncustom command body",
    );
    let mut custom = test_host(&fixture).await;
    custom.state.composer.set_text("/stats 7");
    assert!(custom.state.typed_navigation().is_none());
    let commands: Vec<_> = custom
        .state
        .commands
        .iter()
        .filter(|entry| entry.name == "stats")
        .collect();
    assert_eq!(commands.len(), 1);
    assert!(!commands[0].is_builtin());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn historical_cost_coverage_survives_compact_scrolling_and_refresh_without_revealing_rows() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let parent = saved_session(&host, "private title", None);
    let worker = saved_session(&host, "private worker", Some(parent.id));
    let db = host.runtime.repository.clone();
    let charge = || MessagePart::step_meta("private-deployment", 1000, 999, 0, 0, 99.0);
    for (id, parts) in [
        (parent.id, vec![MessagePart::text("private reply")]),
        (parent.id, vec![charge(), charge()]),
        (
            worker.id,
            vec![MessagePart::step_meta(
                "private-deployment",
                0,
                0,
                0,
                0,
                0.0,
            )],
        ),
    ] {
        db.save_message(&Message::new(id, Role::Assistant, parts, 1))
            .unwrap();
    }
    submit_draft(&mut host, "/stats all").await;
    let ready = next_stats(&mut host).await;
    host.handle_background(ready).await;
    let initial = render_at(&mut host, 112, 42);
    for visible in [
        "Recorded estimate unreported",
        "Missing or ambiguous step reports · 2",
        "Requests with unconfirmed prices · 1",
        "Requests without token counts · 1",
        "Other models · 1 steps",
    ] {
        assert!(initial.contains(visible), "{visible} missing in {initial}");
    }
    for hidden in ["private", "partial", "$99", "$0.00000"] {
        assert!(!initial.contains(hidden));
    }

    db.save_message(&Message::new(
        parent.id,
        Role::Assistant,
        vec![MessagePart::step_meta("test-model", 5, 1, 0, 0, 1e-9)],
        2,
    ))
    .unwrap();
    host_key_plain(&mut host, KeyCode::Char('r')).await;
    let refreshed = next_stats(&mut host).await;
    host.handle_background(refreshed).await;
    let screen = render_at(&mut host, 112, 42);
    assert!(screen.contains("Recorded estimate <$0.00001 · partial"));
    assert!(screen.contains("Replies 4 · Steps 2"));
    assert!(screen.contains("Reported input 5 · Output 1"));
    let mut pages = String::new();
    for _ in 0..32 {
        pages.push_str(&render_at(&mut host, 24, 8));
        let old = view(&host).offset;
        host_key_plain(&mut host, KeyCode::PageDown).await;
        if view(&host).offset == old {
            break;
        }
    }
    for visible in [
        "<$0.00001",
        "partial",
        "ambiguous",
        "unconfirmed",
        "unreported",
    ] {
        assert!(pages.contains(visible), "{visible} missing from {pages}");
    }
    assert!(!pages.contains("private") && !pages.contains("$99"));
    host_key_plain(&mut host, KeyCode::Home).await;
    assert_eq!(render_at(&mut host, 112, 42), screen);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
    assert!(db.load_messages(host.session_id).unwrap().is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn token_display_scales_with_width_height_and_color_and_preserves_plain_metrics() {
    use crate::tui::theme::ColorMode;
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let owner = saved_session(&host, "sensitive title", None);
    host.runtime
        .repository
        .save_message(&Message::new(
            owner.id,
            Role::Assistant,
            vec![
                MessagePart::text("private response"),
                MessagePart::step_meta("test-model", 1_234_500, 67, 0, 0, 12.5),
            ],
            opencode_core::now_millis(),
        ))
        .unwrap();
    submit_draft(&mut host, "/stats 7").await;
    let ready = next_stats(&mut host).await;
    host.handle_background(ready).await;
    let digits = "▄█   ▀▀█ ▀▀█ █ █  █▀▀ █▀▀ ▀▀█";
    for (width, height, colors, large) in [
        (120, 30, ColorMode::Always, true),
        (64, 30, ColorMode::Always, false),
        (120, 20, ColorMode::Always, false),
        (120, 40, ColorMode::Never, false),
        (144, 40, ColorMode::Always, true),
    ] {
        host.state.colors.choice = Some(colors);
        let frame = render_at(&mut host, width, height);
        assert_eq!(frame.contains(digits), large, "{width}x{height} {frame}");
        assert_eq!(frame.contains("Less  · ░ ▒ ▓ █  More"), large);
        for text in [
            "1234567 tokens",
            "Sessions 1",
            "Workers 0",
            "Best streak 1 day",
            "Mon",
            "Sun",
            "UTC",
        ] {
            assert!(frame.contains(text), "{text}: {frame}");
        }
        assert!(
            !frame.contains("sensitive title")
                && !frame.contains("private response")
                && !frame.contains("recorded only")
        );
        assert_eq!(view(&host).offset, 0);
    }
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
}
