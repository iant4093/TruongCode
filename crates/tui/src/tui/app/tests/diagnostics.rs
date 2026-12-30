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

fn start_change(host: &mut Host, owner: Uuid, call: &str, name: &str, file: &str) {
    host.state.busy = true;
    host.state.turn_finished_seen = false;
    host.handle_agent_event(AgentEvent::ToolCallStarted {
        session_id: host.session_id,
        message_id: owner,
        call_id: call.into(),
        name: name.into(),
        arguments: serde_json::json!({"path":file}),
    });
}

fn finish_change(host: &mut Host, owner: Uuid, call: &str, name: &str, file: &str) {
    host.handle_agent_event(AgentEvent::ToolCallCompleted {
        session_id: host.session_id,
        message_id: owner,
        call_id: call.into(),
        name: name.into(),
        output: "done".into(),
        is_error: false,
        cancelled: false,
        exit_code: None,
        truncated: false,
        diff: Some(format!("--- a/{file}\n+++ b/{file}\n@@ -1 +1 @@\n-x\n+y\n")),
        images: Vec::new(),
    });
}

#[tokio::test]
async fn live_file_errors_show_three_clean_locations_and_keep_the_full_report_in_both_layouts() {
    let endpoint = MockAnthropic::start().await;
    for (name, mini) in [("write", None), ("edit", Some(2))] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini;
        if mini.is_some() {
            host.state.view.colors = crate::tui::theme::ColorMode::Never;
            assert!(host.state.monochrome());
        }
        let file = "src/main.rs";
        let owner = Uuid::new_v4();
        start_change(&mut host, owner, "call", name, file);
        notify(
            &mut host,
            file,
            vec![
                issue(file, 8, Severity::Warning, "warning only"),
                issue(file, 3, Severity::Error, "third issue"),
                issue(
                    file,
                    1,
                    Severity::Error,
                    "First 界\u{1b}[2J in /private/do-not-show",
                ),
                issue(file, 2, Severity::Error, "second issue"),
                issue(file, 4, Severity::Error, "fourth issue"),
                issue("src/other.rs", 1, Severity::Error, "another file"),
            ],
        );
        assert!(!rendered_screen(&host.state).contains("second issue"));
        finish_change(&mut host, owner, "call", name, file);
        let text = fork_picker::draw(&mut host, 110, 30);
        assert!(text.contains("Error [1:3] First 界"), "{text}");
        assert!(
            text.contains("Error [2:3] second issue") && text.contains("Error [3:3] third issue"),
            "{text}"
        );
        for absent in [
            "do-not-show",
            "warning only",
            "fourth issue",
            "another file",
            "\u{1b}",
        ] {
            assert!(!text.contains(absent), "{text}");
        }
        let narrow = fork_picker::draw(&mut host, 32, 24);
        assert!(narrow.contains("[1:3]"), "{narrow}");
        assert!(host.state.toggle_latest_tool());
        assert!(!rendered_screen(&host.state).contains("second issue"));
        assert!(host.state.toggle_latest_tool());
        host.state.view.hide_tool_details = true;
        assert!(!rendered_screen(&host.state).contains("second issue"));
        host.state.view.hide_tool_details = false;
        if mini.is_some() {
            host.state.mini_quiet = true;
            assert!(!rendered_screen(&host.state).contains("second issue"));
            host.state.mini_quiet = false;
        }
        host.state.open_diagnostics("", false);
        assert_eq!(viewer(&host).matches.len(), 5);
        assert!(rendered_screen(&host.state).contains("fourth issue"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        notify(&mut host, file, Vec::new());
        assert!(!rendered_screen(&host.state).contains("second issue"));
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn live_file_errors_require_fresh_unique_calls_session_and_exact_destination() {
    let endpoint = MockAnthropic::start().await;
    let file = "src/main.rs";
    let other = "elsewhere/main.rs";
    for case in [
        "stale",
        "duplicate",
        "same file read",
        "multi file patch",
        "wrong path",
        "changed destination",
        "owner",
        "other session",
        "late",
        "cancelled",
        "cancel after diagnostics",
        "turn ended",
        "secret",
        "normalized secret",
        "hidden",
        "reused id",
        "worker",
        "wrong workspace",
    ] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        let owner = Uuid::new_v4();
        let message = "do not project";
        let raw = if case == "normalized secret" {
            "do   not project"
        } else {
            message
        };
        let row = issue(file, 3, Severity::Error, raw);
        match case {
            "secret" | "normalized secret" => {
                fixture
                    .paths
                    .auth_store()
                    .save_api_key("anthropic", message)
                    .unwrap();
            }
            "hidden" => host.state.view.hide_tool_details = true,
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "stale" => notify(&mut host, file, vec![row.clone()]),
            _ => {}
        }
        start_change(&mut host, owner, "one", "write", file);
        host.state.view.hide_tool_details = false;
        match case {
            "duplicate" => start_change(&mut host, owner, "two", "edit", "./src/main.rs"),
            "same file read" => start_change(&mut host, owner, "two", "read", file),
            "multi file patch" => start_change(&mut host, owner, "two", "apply_patch", other),
            "reused id" => start_change(&mut host, owner, "one", "edit", other),
            "cancelled" => host.state.cancelling = true,
            _ => {}
        }
        match case {
            "stale" | "late" => {}
            "other session" => host.handle_agent_event(AgentEvent::DiagnosticsUpdated {
                session_id: Uuid::new_v4(),
                path: file.into(),
                diagnostics: vec![row.clone()],
            }),
            "wrong path" => notify(
                &mut host,
                other,
                vec![issue(other, 3, Severity::Error, message)],
            ),
            _ => notify(&mut host, file, vec![row.clone()]),
        }
        if case == "cancel after diagnostics" {
            host.state.cancelling = true;
        }
        if case == "turn ended" {
            host.handle_agent_event(AgentEvent::TurnFinished {
                session_id: host.session_id,
                reason: TurnStopReason::Cancelled,
                steps: 1,
            });
            host.state.busy = true;
        }
        let finished = if case == "owner" {
            Uuid::new_v4()
        } else {
            owner
        };
        let target = if case == "changed destination" {
            other
        } else {
            file
        };
        finish_change(&mut host, finished, "one", "write", target);
        if case == "late" {
            notify(&mut host, file, vec![row]);
        }
        if case == "wrong workspace" {
            host.state.workspace_root.push("moved");
        }
        let shown = fork_picker::draw(&mut host, 128, 32);
        assert!(!shown.contains(message), "{case} leaked on {shown}");
        assert!(!format!("{:?}", host.state.problems).contains(message));
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn a_label_showing_only_the_size_never_approves_the_file_of_the_same_name() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let owner = Uuid::new_v4();
    let file = "1024 B";
    fixture
        .paths
        .auth_store()
        .save_api_key("anthropic", file)
        .unwrap();
    host.state.busy = true;
    host.state.turn_finished_seen = false;
    host.handle_agent_event(AgentEvent::ToolCallStarted {
        session_id: host.session_id,
        message_id: owner,
        call_id: "same".into(),
        name: "write".into(),
        arguments: serde_json::json!({"path":file,"content":"x".repeat(1024)}),
    });
    assert_eq!(host.state.tool_card(0).unwrap().arguments_summary(), file);
    notify(
        &mut host,
        file,
        vec![issue(file, 4, Severity::Error, "private issue")],
    );
    finish_change(&mut host, owner, "same", "write", file);
    assert!(!rendered_screen(&host.state).contains("private issue"));
    endpoint.shutdown();
}

#[tokio::test]
async fn current_file_errors_keep_parallel_files_distinct_and_drop_old_placements_on_new_writes() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let owner = Uuid::new_v4();
    let first = "src/lib.rs";
    let second = "tests/lib.rs";
    start_change(&mut host, owner, "one", "write", first);
    start_change(&mut host, owner, "two", "edit", second);
    notify(
        &mut host,
        second,
        vec![issue(second, 8, Severity::Error, "later test")],
    );
    notify(
        &mut host,
        first,
        vec![issue(first, 6, Severity::Error, "earlier library")],
    );
    finish_change(&mut host, owner, "one", "write", first);
    finish_change(&mut host, owner, "two", "edit", second);
    let visible = fork_picker::draw(&mut host, 120, 42);
    let (first_card, second_card) = visible.split_once("tests/lib.rs").unwrap();
    assert!(first_card.contains("earlier library") && !first_card.contains("later test"));
    assert!(second_card.contains("later test") && !second_card.contains("earlier library"));
    let next = Uuid::new_v4();
    start_change(&mut host, next, "one", "write", first);
    finish_change(&mut host, next, "one", "write", first);
    let refreshed = fork_picker::draw(&mut host, 120, 48);
    assert!(
        !refreshed.contains("earlier library") && refreshed.contains("later test"),
        "{refreshed}"
    );
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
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
async fn docked_chat_expanded_diagnostic_reaches_the_last_wrapped_line() {
    use crate::tui::terminal_pane::Panel;
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let path = "src/long.rs";
    // Keep the complete message below the 320-character admission cap.
    let text = format!("{} last-word", "界".repeat(285));
    notify(
        &mut host,
        path,
        vec![issue(path, 1, Severity::Warning, &text)],
    );
    workspace_shortcut(&mut host, 'l').await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(viewer(&host).expanded);
    let (dock, _receiver) = Panel::docked_fixture();
    host.state.terminals = dock;
    let first = fork_picker::draw(&mut host, 112, 15);
    assert_eq!(viewer(&host).width, 52);
    assert!(!first.contains("last-word"));
    host_key_plain(&mut host, KeyCode::End).await;
    let last = fork_picker::draw(&mut host, 112, 15);
    assert!(last.contains("last-word"), "{last}");
    assert!(host.state.terminals.shutdown().await);
    resize(&mut host, 112, 15);
    assert_eq!(viewer(&host).width, 100);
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
