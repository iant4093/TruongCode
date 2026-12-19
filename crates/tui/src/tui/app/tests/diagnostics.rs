use super::*;
use crate::tui::diagnostics::DiagnosticsMenu;
use crossterm::event::{KeyEventKind, MouseEventKind};
use opencode_core::permission::{PermissionAction, PermissionRequest};
use opencode_core::{DiagnosticSeverity as Severity, LspDiagnostic};

fn issue(path: &str, line: u32, severity: Severity, message: &str) -> LspDiagnostic {
    LspDiagnostic {
        path: path.into(),
        line,
        column: 3,
        severity,
        message: message.into(),
        code: Some("E0308".into()),
        source: Some("rustc".into()),
    }
}

fn notify(host: &mut Host, file: &str, rows: Vec<LspDiagnostic>) {
    host.handle_agent_event(AgentEvent::DiagnosticsUpdated {
        session_id: host.session_id,
        path: opencode_core::normalize_path(&host.state.workspace_root.join(file)),
        diagnostics: rows,
    });
}

fn viewer(host: &Host) -> &DiagnosticsMenu {
    let Overlay::Diagnostics(menu) = &host.state.overlay else {
        panic!("missing diagnostics viewer")
    };
    menu
}

fn resize(host: &mut Host, width: u16, height: u16) {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
}

#[tokio::test]
async fn snapshot_restores_invalidate_reports_only_after_success() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let file = "tracked.txt";
    let row = issue(file, 1, Severity::Warning, "Changed");
    notify(&mut host, file, vec![row.clone()]);
    host.undo().await;
    assert_eq!(host.state.diagnostics.len(), 1);
    let path = seed_shell_redo(&host, &fixture).await;
    host.redo().await;
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "after");
    assert!(host.state.diagnostics.is_empty());
    notify(&mut host, file, vec![row]);
    host.undo().await;
    assert_eq!(std::fs::read_to_string(path).unwrap(), "before");
    assert!(host.state.diagnostics.is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn problems_alias_filters_sanitized_live_results_and_tracks_the_selected_file() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let file = "src/main.rs";
    let error = issue(
        file,
        7,
        Severity::Error,
        "Wrong type \u{1b}[2J in /Users/private/raw source.rs",
    );
    let warning = issue(file, 4, Severity::Warning, "Unused name");
    notify(&mut host, file, vec![warning.clone(), error]);
    submit_draft(&mut host, "/problems RustC E0308").await;
    assert!(host.state.composer.is_empty());
    assert_eq!(viewer(&host).matches.len(), 2);
    let screen = rendered_screen(&host.state);
    assert!(
        screen.contains("Diagnostics · All · 2")
            && screen.contains("src/main.rs:7:3")
            && screen.contains("Error · rustc · E0308"),
        "{screen}"
    );
    assert!(screen.contains("Wrong type") && screen.contains("[path omitted]"));
    assert!(!screen.contains("private") && !screen.contains('\u{1b}'));
    assert!(!format!("{:?}", host.state.problems).contains("Wrong type"));
    assert!(!format!("{:?}", host.state.overlay).contains("RustC"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    let other = issue("src/lib.rs", 2, Severity::Error, "Other issue");
    notify(&mut host, "src/lib.rs", vec![other]);
    assert!(viewer(&host).expanded);
    assert_eq!(viewer(&host).current(&host.state.problems).unwrap().0, file);
    assert!(!rendered_screen(&host.state).contains("Other issue"));
    notify(&mut host, file, vec![warning]);
    assert!(!viewer(&host).expanded);
    assert!(!rendered_screen(&host.state).contains("Wrong type"));
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert_eq!(viewer(&host).severity, Some(Severity::Error));
    assert_eq!(viewer(&host).matches.len(), 1);
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert_eq!(viewer(&host).severity, Some(Severity::Warning));
    assert_eq!(viewer(&host).current(&host.state.problems).unwrap().0, file);
    host.state.handle_paste(" Unused");
    assert_eq!(viewer(&host).matches.len(), 1);
    host.state.handle_paste("\n/clear");
    assert!(viewer(&host).invalid_query);
    assert_eq!(viewer(&host).query, "RustC E0308 Unused");
    host_key_plain(&mut host, KeyCode::Backspace).await;
    assert_eq!(viewer(&host).query, "RustC E0308 Unuse");
    notify(&mut host, file, Vec::new());
    assert!(rendered_screen(&host.state).contains("No matching diagnostics"));
    notify(&mut host, "src/lib.rs", Vec::new());
    assert!(host.state.diagnostics.is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    submit_draft(&mut host, "/diagnostics").await;
    assert!(rendered_screen(&host.state).contains("No diagnostics in this chat."));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.composer.history().is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn diagnostics_keyboard_paging_and_mouse_wheel_never_touch_the_draft_or_pending_files() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    fixture.write_workspace_file("keep.pdf", "%PDF-1.7\npayload\n%%EOF");
    submit_draft(&mut host, "/attach keep.pdf").await;
    host.state.composer.set_text("a draft in progress");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let path = "src/long.rs";
    let rows = (1..=20)
        .map(|line| {
            issue(
                path,
                line,
                Severity::Information,
                &"long content ".repeat(45),
            )
        })
        .collect();
    notify(&mut host, path, rows);
    workspace_shortcut(&mut host, 'l').await;
    assert!(rendered_screen(&host.state).contains("· limited"));
    for (width, height) in [(1, 1), (8, 4), (20, 8), (66, 14)] {
        resize(&mut host, width, height);
    }
    let page = viewer(&host).page;
    assert!((2..10).contains(&page));
    host_key_plain(&mut host, KeyCode::PageDown).await;
    assert_eq!(viewer(&host).selected, page);
    host_key_plain(&mut host, KeyCode::PageUp).await;
    assert_eq!(viewer(&host).selected, 0);
    host.state.handle_mouse(MouseEventKind::ScrollDown);
    assert_eq!(viewer(&host).selected, 1);
    host_key_plain(&mut host, KeyCode::End).await;
    assert_eq!(viewer(&host).selected, viewer(&host).matches.len() - 1);
    host_key_plain(&mut host, KeyCode::Enter).await;
    resize(&mut host, 30, 9);
    host_key_plain(&mut host, KeyCode::PageDown).await;
    assert!(viewer(&host).offset > 0);
    host.state.handle_paste("do not put this into my draft");
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(!viewer(&host).expanded && viewer(&host).query.is_empty());
    host_key_plain(&mut host, KeyCode::Home).await;
    assert_eq!(viewer(&host).selected, 0);
    host.state.handle_paste(&"a".repeat(129));
    assert!(viewer(&host).invalid_query);
    host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert!(host.state.overlay.is_none());
    let repeat = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
    assert_eq!(host.state.composer.text(), "a draft in progress");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(host.state.composer.history().is_empty());
    assert_eq!(host.state.file_labels().next(), Some(("PDF", "keep.pdf")));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn diagnostics_never_cross_sessions_workers_or_successful_runtime_reloads() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let parent = host.session_id;
    let row = issue("main.rs", 9, Severity::Hint, "From first chat");
    notify(&mut host, "main.rs", vec![row.clone()]);
    host.new_session();
    host.handle_agent_event(AgentEvent::DiagnosticsUpdated {
        session_id: parent,
        path: "main.rs".into(),
        diagnostics: vec![row.clone()],
    });
    assert!(host.state.diagnostics.is_empty());
    host.load_session(parent).await;
    assert!(host.state.diagnostics.is_empty());
    notify(&mut host, "main.rs", vec![row.clone()]);
    let child = host
        .runtime
        .repository
        .create_session(
            &NewSession::new(
                opencode_core::normalize_path(&host.runtime.workspace_root),
                "test-model",
            )
            .with_parent_id(parent),
        )
        .unwrap();
    host.load_session(child.id).await;
    assert_eq!(host.state.worker_parent, Some(parent));
    submit_draft(&mut host, "/problems").await;
    assert!(viewer(&host).matches.is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.load_session(parent).await;
    notify(&mut host, "main.rs", vec![row]);
    assert_eq!(host.state.diagnostics.len(), 1);
    submit_draft(&mut host, "/reload").await;
    assert_eq!(host.session_id, parent);
    assert!(host.state.diagnostics.is_empty());
    assert!(host.state.problems.get((0, 0)).is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn live_diagnostics_yield_to_consent_and_pause_queued_sends_at_completion() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_queue_job(&mut host);
    queue_text(&mut host, "pending follow-up").await;
    workspace_shortcut(&mut host, 'l').await;
    let path = "src/live.rs";
    notify(
        &mut host,
        path,
        vec![issue(path, 7, Severity::Error, "Live result")],
    );
    assert_eq!(viewer(&host).matches.len(), 1);
    host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert!(host.state.busy && !host.state.cancelling);
    workspace_shortcut(&mut host, 'l').await;
    let event = synthetic_turn(&host, TurnStopReason::Completed);
    host.handle_background(event).await;
    assert_eq!(host.state.queued().unwrap()[0], "pending follow-up");
    assert!(!host.state.followups.running(host.session_id));
    host.execute_effect(Effect::SendPrompt("must never send".into()))
        .await;
    assert_eq!(viewer(&host).matches.len(), 1);
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: path.into(),
        description: None,
    });
    assert!(host.state.overlay.is_none() && host.state.pending_permission.is_some());
    host.state.open_diagnostics("", false);
    assert!(host.state.overlay.is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
