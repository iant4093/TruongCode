use super::super::fork_picker::draw as frame;
use super::*;
use crate::tui::{display::MiniFooter, mini::tests::measured_footer};
use crossterm::event::{
    MouseButton::{Left, Right},
    MouseEvent,
    MouseEventKind::{self, Down, Drag, ScrollDown, ScrollUp, Up},
};

type Point = (u16, u16);

async fn mouse(host: &mut Host, kind: MouseEventKind, (column, row): Point) {
    host.handle_terminal_event(Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }))
    .await;
}

fn painted_badge(host: &mut Host, label: &str) -> Point {
    let text = frame(host, 100, 24);
    assert!(text.contains(label), "{text}");
    let hit = host.state.goal_hint.unwrap().hit;
    assert_eq!(usize::from(hit.width), label.chars().count());
    (hit.x + 2, hit.y)
}

async fn open_footer(host: &mut Host, label: &str) {
    let point = painted_badge(host, label);
    mouse(host, MouseEventKind::Moved, point).await;
    mouse(host, Down(Left), point).await;
    assert!(host.state.overlay.is_none());
    // A repaint between down/up is normal in a running terminal.
    assert_eq!(painted_badge(host, label), point);
    mouse(host, Up(Left), point).await;
    assert!(matches!(menu(host).phase, Phase::Status));
}

async fn paused(f: &TuiFixture, objective: &str, mini: bool) -> Host {
    let mut setup = test_host(f).await;
    setup.rename_session(setup.session_id, "Saved".into());
    save_paused(&setup, objective);
    let owner = setup
        .runtime
        .repository
        .get_session(setup.session_id)
        .unwrap()
        .unwrap();
    drop(setup);
    let mut options = f.options();
    options.mini_replay = mini.then_some(0);
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let mut host = Host::open(runtime, options, Some(owner), None).unwrap();
    host.state.view.mouse_capture = true;
    host
}

const PAUSED: &str = "◎ goal paused";

#[tokio::test]
async fn paused_goal_scrolls_real_lines_through_the_saved_reason_in_both_layouts() {
    let provider = MockAnthropic::start().await;
    let objective = (1..=14)
        .map(|n| format!("Step {n}: ship part {n} of the sidebar"))
        .collect::<Vec<_>>()
        .join("\n");
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = paused(&f, &objective, mini).await;
        let original = status(&host);
        if mini {
            for footer in [
                MiniFooter::Standard,
                MiniFooter::Compact,
                MiniFooter::Detailed,
            ] {
                host.state.view.mini_footer = footer;
                let text = measured_footer(&host.state, 80);
                assert!(text.contains("/goal for details"), "{text}");
                assert!(!text.to_lowercase().contains("paused"), "{text}");
                assert!(!text.contains("Review stopped."), "{text}");
                let private = frame(&mut host, 100, 24);
                assert!(private.contains(PAUSED), "{private}");
                assert!(!text.contains("sidebar"));
            }
        }
        host.state.composer.set_text("unsent notes");
        host.state.view.prompt_hints = false;
        open_footer(&mut host, PAUSED).await;
        let surface = |host: &mut Host| frame(host, 100, 24);
        let first = surface(&mut host);
        assert!(
            first.contains("Step 1:") && first.contains("Step 10:") && !first.contains("Step 11:"),
            "{first}"
        );
        assert!(
            first.contains("Goal paused · /goal") && first.contains("C Clear"),
            "{first}"
        );
        assert!(first.contains("j/k") && first.contains("Home/End") && first.contains("Wheel"));
        for (key, appears, absent) in [
            (KeyCode::Down, "Step 11:", "Step 1:"),
            (KeyCode::End, "Review stopped.", "Step 7:"),
            (KeyCode::Char('k'), "Step 7:", "Review stopped."),
            (KeyCode::PageUp, "Step 1:", "Step 11:"),
            (KeyCode::PageDown, "Review stopped.", "Step 7:"),
            (KeyCode::Home, "Step 1:", "Step 11:"),
            (KeyCode::Char('j'), "Step 11:", "Step 1:"),
            (KeyCode::Up, "Step 1:", "Step 11:"),
        ] {
            host_key_plain(&mut host, key).await;
            let text = surface(&mut host);
            assert!(
                text.contains(appears) && !text.contains(absent),
                "{key:?}: {text}"
            );
            confirm(&mut host).await;
            assert!(matches!(menu(&host).phase, Phase::Status));
        }
        mouse(&mut host, ScrollDown, (50, 13)).await;
        assert!(surface(&mut host).contains("Step 11:"));
        mouse(&mut host, ScrollUp, (50, 13)).await;
        assert!(surface(&mut host).contains("Step 1:"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), "unsent notes");
        assert_eq!(status(&host), original);
        assert!(committed(&host).is_empty());
        assert!(host.active_job.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn goal_footer_rechecks_revision_session_and_the_painted_cell_before_opening() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = paused(&f, "reviewed revision", false).await;
    let session = host.session_id;
    let original = status(&host);
    let point = painted_badge(&mut host, PAUSED);
    for kind in [Up(Left), Down(Right), Drag(Left)] {
        painted_badge(&mut host, PAUSED);
        mouse(&mut host, kind, point).await;
        mouse(&mut host, Up(Left), point).await;
        assert!(host.state.overlay.is_none());
    }
    for cause in ["moved", "resized", "changed", "key", "off"] {
        let point = painted_badge(&mut host, PAUSED);
        mouse(&mut host, Down(Left), point).await;
        let mut release = point;
        match cause {
            "moved" => release.0 += 1,
            "resized" => {
                frame(&mut host, 101, 24);
            }
            "changed" => host.state.session_id = Some(Uuid::new_v4()),
            "key" => {
                // The host owns the pointer lifecycle. Deliver the actual
                // terminal event, including the pre-reducer interruption.
                host.handle_terminal_event(Event::Key(KeyEvent::new(
                    KeyCode::Char('z'),
                    KeyModifiers::NONE,
                )))
                .await;
                assert!(host.state.goal_hint.is_none());
            }
            _ => host.state.view.mouse_capture = false,
        }
        mouse(&mut host, Up(Left), release).await;
        assert!(
            host.state.overlay.is_none(),
            "{cause}: {:?}",
            host.state.overlay
        );
        host.state.session_id = Some(session);
        host.state.view.mouse_capture = true;
        assert_eq!(status(&host), original);
    }
    assert_eq!(host.state.composer.text(), "z");
    // Even a private screen that exits the draw path early invalidates a
    // prior press. Opening the review cannot start a terminal process.
    painted_badge(&mut host, PAUSED);
    mouse(&mut host, Down(Left), point).await;
    host.open_terminal(session, Some(if cfg!(windows) { "cmd" } else { "sh" }));
    assert!(frame(&mut host, 130, 32).contains("Open local terminal"));
    assert!(host.state.goal_hint.is_none());
    host.state.terminals.hide();
    host.state.terminals.painted_chat();
    painted_badge(&mut host, PAUSED);
    mouse(&mut host, Up(Left), point).await;
    assert!(host.state.overlay.is_none());
    painted_badge(&mut host, PAUSED);
    mouse(&mut host, Down(Left), point).await;
    save_paused(&host, "Replacement objective");
    mouse(&mut host, Up(Left), point).await;
    assert!(host.state.overlay.is_none());
    assert!(!draw(&mut host).contains("Replacement objective"));
    open_footer(&mut host, PAUSED).await;
    assert!(draw(&mut host).contains("Replacement objective"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    let point = painted_badge(&mut host, PAUSED);
    mouse(&mut host, Down(Left), point).await;
    host.new_session();
    mouse(&mut host, Up(Left), point).await;
    assert_ne!(host.session_id, session);
    assert!(host.state.overlay.is_none());
    assert!(!draw(&mut host).contains(PAUSED));
    assert!(host.state.goal_hint.is_none());
    host.load_session(session).await;
    assert!(draw(&mut host).contains(PAUSED));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn goal_scroll_distinguishes_short_status_edit_and_contiguous_paid_review() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = paused(&f, "Short 正文", false).await;
    let original = status(&host);
    open_footer(&mut host, PAUSED).await;
    let short = draw(&mut host);
    assert!(short.contains("Short") && !short.contains("j/k"));
    host_key_plain(&mut host, KeyCode::Char('j')).await;
    assert_eq!(menu(&host).paint.offset, 0);
    host_key_plain(&mut host, KeyCode::Char('n')).await;
    draw(&mut host);
    host_type(&mut host, "jk").await;
    host_key_plain(&mut host, KeyCode::Home).await;
    host_key_plain(&mut host, KeyCode::Char('字')).await;
    host_key_plain(&mut host, KeyCode::End).await;
    mouse(&mut host, ScrollDown, (4, 8)).await;
    assert_eq!(menu(&host).text.as_str(), "字jk");
    for _ in 0..17 {
        host_key(&mut host, KeyCode::Enter, KeyModifiers::SHIFT).await;
        host_type(&mut host, "🧰 Verify e\u{301}").await;
    }
    frame(&mut host, 64, 15);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(matches!(menu(&host).phase, Phase::Review(_, false)));
    assert!(frame(&mut host, 64, 15).contains("PgDn to review"));
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(frame(&mut host, 64, 15).contains("Home to review"));
    confirm(&mut host).await;
    host_key_plain(&mut host, KeyCode::Home).await;
    for _ in 0..40 {
        if frame(&mut host, 64, 15).contains("Ctrl+Y Start") {
            break;
        }
        host_key_plain(&mut host, KeyCode::Char('j')).await;
    }
    assert!(menu(&host).paint.complete);
    mouse(&mut host, ScrollUp, (5, 6)).await;
    confirm(&mut host).await;
    assert!(host.active_job.is_none());
    host.handle_terminal_event(Event::Resize(45, 10)).await;
    assert!(frame(&mut host, 45, 10).contains("Resize"));
    confirm(&mut host).await;
    assert_eq!(status(&host), original);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(committed(&host).is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn goal_footer_only_inspects_the_running_job_until_an_explicit_pause() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut runtime = Runtime::build(f.options().runtime_options()).await.unwrap();
    runtime.provider = Arc::new(super::super::aside::Duplex::default());
    let mut host = Host::new(runtime, f.options()).unwrap();
    host.state.view.mouse_capture = true;
    host.rename_session(host.session_id, "Running".into());
    type_line(&mut host, "/goal check progress").await;
    assert!(draw(&mut host).contains("Start once"));
    confirm(&mut host).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            host.drain_events();
            if host.state.stream_assistant.is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let job = host.active_job.unwrap();
    open_footer(&mut host, "◎ goal running").await;
    assert!(draw(&mut host).contains("P Pause"));
    host_key_plain(&mut host, KeyCode::Char('r')).await;
    confirm(&mut host).await;
    assert_eq!(host.active_job, Some(job));
    assert!(!host.state.cancelling);
    host_key_plain(&mut host, KeyCode::Char('p')).await;
    assert!(host.state.cancelling);
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
    let history = committed(&host);
    open_footer(&mut host, PAUSED).await;
    let screen = draw(&mut host);
    assert!(screen.contains("R Resume") && screen.contains("check progress"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.active_job.is_none());
    assert!(draw(&mut host).contains(PAUSED));
    assert_eq!(committed(&host), history);
    assert_eq!(status(&host).unwrap().rounds, 0);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn goal_clear_needs_a_full_fresh_screen_and_cannot_answer_an_interrupting_permission() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = paused(&f, &"Start here\n".repeat(22), false).await;
    let saved = status(&host);
    open_footer(&mut host, PAUSED).await;
    host.state.view.mouse_capture = false;
    let text = frame(&mut host, 100, 24);
    assert!(text.contains("j/k") && !text.contains("Wheel"));
    mouse(&mut host, ScrollDown, (30, 10)).await;
    assert_eq!(menu(&host).paint.offset, 0);
    host_key_plain(&mut host, KeyCode::Char('c')).await;
    assert!(frame(&mut host, 100, 15).contains("PgDn to review"));
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(frame(&mut host, 100, 15).contains("Home to review"));
    confirm(&mut host).await;
    assert_eq!(status(&host), saved);
    assert!(frame(&mut host, 100, 50).contains("Ctrl+Y Clear"));
    // The terminal has already changed size, but the resize event itself
    // has not been delivered. The capped dialog width is still identical.
    let Overlay::Goal(menu) = &mut host.state.overlay else {
        panic!()
    };
    menu.check_screen(ratatui::layout::Size::new(101, 50));
    confirm(&mut host).await;
    assert_eq!(status(&host), saved);
    assert!(frame(&mut host, 101, 50).contains("Ctrl+Y Clear"));
    host.state
        .present_permission(opencode_core::PermissionRequest {
            id: Uuid::new_v4(),
            session_id: host.session_id,
            action: opencode_core::PermissionAction::Read,
            target: "src/fresh_permission.rs".into(),
            description: None,
        });
    for key in [KeyCode::Char('j'), KeyCode::Char('k'), KeyCode::Char('y')] {
        assert!(host
            .state
            .handle_key(KeyEvent::new(key, KeyModifiers::NONE), Instant::now())
            .is_empty());
    }
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert!(host.state.goal_hint.is_none() && host.state.displayed_goal().is_none());
    assert_eq!(status(&host), saved);
    assert!(committed(&host).is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

const COMPLETE: &str = "◎ goal complete";

async fn completed(f: &TuiFixture, mini: bool) -> Host {
    let mut host = paused(f, "Private completed objective", mini).await;
    let id = host.session_id;
    let repo = &host.runtime.repository;
    let owner = repo.get_session(id).unwrap().unwrap();
    let old = repo.session_goal(&owner).unwrap().unwrap();
    let revision = old.revision;
    let goal = opencode_storage::repository::SessionGoal {
        revision: Uuid::new_v4(),
        reason: "Private review result".into(),
        complete: true,
        ..old
    };
    assert!(repo
        .compare_exchange_goal(&owner, Some(revision), Some(&goal))
        .unwrap());
    host.new_session();
    assert!(!draw(&mut host).contains(COMPLETE));
    host.load_session(id).await;
    host.state.view.mouse_capture = true;
    host
}

#[tokio::test]
async fn completed_status_is_private_until_inspected_and_x_only_enters_clear_review() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = completed(&f, mini).await;
        host.state.composer.set_text("Keep this prompt");
        let initial = status(&host);
        let screen = frame(&mut host, 100, 24);
        assert!(screen.contains(COMPLETE), "{screen}");
        assert!(!screen.contains("Private"));
        open_footer(&mut host, COMPLETE).await;
        let page = frame(&mut host, 100, 24);
        for label in [
            "Goal complete",
            "Private completed objective",
            "Private review result",
            "C Clear (X)",
        ] {
            assert!(page.contains(label), "{page}");
        }
        assert!(!page.contains("R Resume"));
        host_key_plain(&mut host, KeyCode::Char('r')).await;
        assert!(matches!(menu(&host).phase, Phase::Status));
        host_key_plain(&mut host, KeyCode::Char('x')).await;
        assert!(matches!(menu(&host).phase, Phase::Clear));
        confirm(&mut host).await;
        assert_eq!(status(&host), initial);
        assert!(frame(&mut host, 100, 24).contains("Ctrl+Y Clear"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(status(&host), initial);
        open_footer(&mut host, COMPLETE).await;
        frame(&mut host, 100, 24);
        host_key(&mut host, KeyCode::Char('X'), KeyModifiers::SHIFT).await;
        assert!(frame(&mut host, 100, 24).contains("Ctrl+Y Clear"));
        confirm(&mut host).await;
        assert!(status(&host).is_none());
        assert_eq!(host.state.composer.text(), "Keep this prompt");
        assert!(!frame(&mut host, 100, 24).contains(COMPLETE));
        assert!(host.state.goal_hint.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn a_replaced_completed_footer_requires_a_fresh_click_in_both_layouts() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = completed(&f, mini).await;
        let point = painted_badge(&mut host, COMPLETE);
        mouse(&mut host, Down(Left), point).await;
        save_paused(&host, "Replacement objective");
        mouse(&mut host, Up(Left), point).await;
        assert!(host.state.overlay.is_none());
        let screen = frame(&mut host, 100, 24);
        assert!(!screen.contains("Replacement objective") && !screen.contains(COMPLETE));
        open_footer(&mut host, PAUSED).await;
        assert!(frame(&mut host, 100, 24).contains("Replacement objective"));
        host_key_plain(&mut host, KeyCode::Char('x')).await;
        assert!(frame(&mut host, 100, 24).contains("Ctrl+Y Clear"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(status(&host).unwrap().objective, "Replacement objective");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
