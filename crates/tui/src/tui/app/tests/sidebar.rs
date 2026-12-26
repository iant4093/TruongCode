use super::*;
use crate::tui::display::{Setting, TranscriptDisplay};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use opencode_core::{
    todo::{TodoItem, TodoStatus},
    PermissionAction, PermissionRequest, TokenUsage,
};

fn draw(host: &mut Host) -> String {
    fork_picker::draw(host, 142, 29)
}

async fn press(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

#[tokio::test]
async fn session_sidebar_opt_in_is_owned_by_the_user_and_preserves_drafts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file("tui-view.json", r#"{"sidebar":true}"#);
    let mut host = test_host(&fixture).await;
    assert!(!host.state.view.sidebar);
    assert!(!draw(&mut host).contains("Session usage"));
    host.state.composer.set_text("unsent draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(&mut host, "toggle session sidebar").await;
    press(&mut host, KeyCode::Enter).await;
    let Overlay::Transcript { selected } = host.state.overlay else {
        panic!("expected view control")
    };
    assert_eq!(Setting::ALL[selected], Setting::Sidebar);
    assert!(!host.state.view.sidebar);
    press(&mut host, KeyCode::Enter).await;
    press(&mut host, KeyCode::Esc).await;
    assert!(TranscriptDisplay::load(&fixture.paths.data_dir).sidebar);
    assert!(draw(&mut host).contains("Session usage"));
    assert_eq!(host.state.composer.text(), "unsent draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    host.state.composer.clear();
    submit_draft(&mut host, "/settings sidebar").await;
    assert!(
        matches!(&host.state.overlay,Overlay::Settings(menu) if menu.choice()==Some(Setting::Sidebar))
    );
    assert!(draw(&mut host).contains("Session sidebar"));
    press(&mut host, KeyCode::Esc).await;
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn session_sidebar_disappears_in_narrow_short_mini_and_worker_frames_without_moving_editor() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("A selected 界 draft");
    host.state.composer.select_all();
    let selection = host.state.composer.selection();
    assert!(selection.is_some());
    let width = 121;
    fork_picker::draw(&mut host, width, 29);
    let composer = host.state.composer_width;
    host.state.change_view(Setting::Sidebar, false);
    assert!(fork_picker::draw(&mut host, width, 29).contains("Session usage"));
    assert_eq!(host.state.composer_width, composer);
    for (w, h) in [(120, 29), (144, 12), (1, 1), (48, 8)] {
        assert!(!fork_picker::draw(&mut host, w, h).contains("Session usage"));
    }
    host.state.mini_replay = Some(3);
    assert!(!draw(&mut host).contains("Session usage"));
    host.state.mini_replay = None;
    host.state.worker_parent = Some(Uuid::new_v4());
    assert!(!draw(&mut host).contains("Session usage"));
    host.state.worker_parent = None;
    assert!(draw(&mut host).contains("Session usage"));
    assert_eq!(host.state.composer.selection(), selection);
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "requested.txt".into(),
        description: None,
    });
    assert!(draw(&mut host)
        .to_ascii_lowercase()
        .contains("permission required"));
    assert!(host.state.pending_permission.is_some());
    assert!(host.state.view.sidebar);
    provider.shutdown();
}

#[tokio::test]
async fn session_sidebar_uses_scoped_usage_and_task_counts_only() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.change_view(Setting::Sidebar, false);
    let model = host.state.model_id.clone();
    host.state.usage_step(
        Uuid::new_v4(),
        &model,
        TokenUsage {
            input_tokens: 200,
            output_tokens: 50,
            cache_read_tokens: 200,
            cache_write_tokens: 0,
        },
        0.25,
    );
    let todos = [
        TodoStatus::InProgress,
        TodoStatus::Completed,
        TodoStatus::Cancelled,
        TodoStatus::Pending,
        TodoStatus::Pending,
    ]
    .into_iter()
    .enumerate()
    .map(|(n, status)| TodoItem {
        id: format!("private-id-{n}"),
        status,
        content: "private command \u{1b}]0;do not expose".into(),
    })
    .collect();
    host.state.apply_event(&AgentEvent::TodoListUpdated {
        session_id: host.session_id,
        todos,
    });
    host.state.apply_event(&AgentEvent::TodoListUpdated {
        session_id: Uuid::new_v4(),
        todos: vec![],
    });
    let screen = draw(&mut host);
    for expected in [
        "Tasks · 1 of 5 complete",
        "1 in progress · 2 pending",
        "1 cancelled",
        "Tracked cost     $0.2500",
        "Total            tok 450",
        "Cache read       50%",
    ] {
        assert!(screen.contains(expected), "{expected}: {screen}");
    }
    assert!(!screen.contains("private-id") && !screen.contains("private command"));
    host.state.usage.missed();
    let partial = draw(&mut host);
    assert!(partial.contains("tok ≥450") && partial.contains("Last context     Not reported"));
    let mut other = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap();
    other.id = Uuid::new_v4();
    host.state.begin_session(&other, &[]);
    let switched = draw(&mut host);
    assert!(switched.contains("No live task list") && !switched.contains("tok ≥450"));
    assert!(!switched.contains("0.2500") && !switched.contains("2 pending"));
    provider.shutdown();
}

#[tokio::test]
async fn session_sidebar_connection_counts_refresh_without_names_commands_or_project_configuration()
{
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(
        &(mcp::entry("private-server", true) + &mcp::entry("private-disabled", false)),
    );
    fixture.write_workspace_file(
        "opencode.toml",
        &(fixture.read_workspace_file("opencode.toml") + &mcp::entry("untrusted", true)),
    );
    let mut host = test_host(&fixture).await;
    host.state.change_view(Setting::Sidebar, false);
    let view = draw(&mut host);
    assert!(
        view.contains("1 of 2 connected") && view.contains("Tools 1 · Prompts 1"),
        "{view}"
    );
    for hidden in [
        "private-server",
        "private-disabled",
        "local-transport-only",
        "untrusted",
        "picker_stdio_peer",
    ] {
        assert!(!view.contains(hidden));
    }
    assert!(host.runtime.mcp.disconnect("private-server").await);
    assert!(host.sync_mcp_picker());
    let view = draw(&mut host);
    assert!(view.contains("0 of 2 connected") && view.contains("Tools 0 · Prompts 0"));
    host.state.workspace_root = host.state.workspace_root.join("elsewhere");
    assert!(draw(&mut host).contains("Status unavailable"));
    provider.shutdown();
}

#[tokio::test]
async fn session_sidebar_uses_the_actual_scrollbar_and_reanchors_on_resize() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.scrollbar = true;
    host.state.change_view(Setting::Sidebar, false);
    host.state.transcript = (0..80)
        .map(|i| TranscriptEntry::User {
            text: format!("Entry {i} {}", "two words ".repeat(i % 16)),
        })
        .collect();
    host.state.follow_latest();
    draw(&mut host);
    let click = |column| {
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row: 5,
            modifiers: KeyModifiers::NONE,
        })
    };
    host.handle_terminal_event(click(141)).await;
    assert!(host.state.follow_latest);
    host.handle_terminal_event(click(141 - 42)).await;
    assert!(!host.state.follow_latest && host.state.scroll_back > 0);
    draw(&mut host);
    let first = host.state.viewport_entry;
    assert!(first.is_some());
    host.handle_terminal_event(Event::Resize(120, 29)).await;
    assert!(!fork_picker::draw(&mut host, 120, 29).contains("Session usage"));
    assert_eq!(host.state.viewport_entry, first);
    let back = host.state.scroll_back;
    host.handle_terminal_event(click(119)).await;
    assert!(host.state.scroll_back > back);
    assert!(draw(&mut host).contains("Session usage"));
    host.state.apply_event(&AgentEvent::ToolCallStarted {
        session_id: host.session_id,
        message_id: Uuid::new_v4(),
        call_id: "session-selection".into(),
        name: "selected-card".into(),
        arguments: serde_json::json!({}),
    });
    host.state.selected_tool = Some(0);
    for width in [142, 120, 121] {
        let screen = fork_picker::draw(&mut host, width, 29);
        assert!(screen.contains("selected-card"), "{screen}");
        assert_eq!(host.state.selected_tool, Some(0));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

async fn overview(host: &mut Host) {
    host_key(host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
    press(host, KeyCode::Char('=')).await;
    assert!(matches!(host.state.overlay, Overlay::Overview(_)));
    assert!(host.state.overlay.is_modal());
}

#[tokio::test]
async fn overview_tracks_narrow_frames_without_changing_the_draft_sidebar_or_scrollback() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("review 界 draft");
    host.state.composer.select_all();
    let range = host.state.composer.selection();
    assert!(range.is_some());
    let before = fork_picker::draw(&mut host, 70, 21);
    let width = host.state.composer_width;
    overview(&mut host).await;
    let full = fork_picker::draw(&mut host, 70, 21);
    assert!(
        full.contains("Session overview")
            && full.contains("Session usage")
            && full.contains("MCP servers"),
        "{full}"
    );
    assert_eq!(width, host.state.composer_width);
    assert!(!host.state.view.sidebar);
    for (w, h) in [(1, 1), (10, 4), (25, 7), (90, 9)] {
        let view = fork_picker::draw(&mut host, w, h);
        if w >= 25 {
            assert!(view.contains("Session usage"), "{view}");
            assert!(!view.contains("MCP servers"));
            press(&mut host, KeyCode::End).await;
            let lower = fork_picker::draw(&mut host, w, h);
            assert!(lower.contains("/mcps"), "{lower}");
            assert!(!lower.contains("Session usage"));
            press(&mut host, KeyCode::Home).await;
        }
    }
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::ScrollDown,
    ] {
        host.handle_terminal_event(Event::Mouse(MouseEvent {
            kind,
            column: 2,
            row: 2,
            modifiers: KeyModifiers::NONE,
        }))
        .await;
    }
    assert!(matches!(&host.state.overlay,Overlay::Overview(menu) if menu.offset==1));
    press(&mut host, KeyCode::Char('k')).await;
    assert!(matches!(&host.state.overlay,Overlay::Overview(menu) if menu.offset==0));
    press(&mut host, KeyCode::PageDown).await;
    assert!(matches!(&host.state.overlay,Overlay::Overview(menu) if menu.offset>1));
    host.handle_terminal_event(Event::Paste("/clear".into()))
        .await;
    press(&mut host, KeyCode::Enter).await;
    assert!(matches!(host.state.overlay, Overlay::Overview(_)));
    assert!(fork_picker::draw(&mut host, 70, 21).contains("Session usage"));
    press(&mut host, KeyCode::Esc).await;
    assert!(!host.state.overlay.is_modal());
    assert_eq!(host.state.composer.text(), "review 界 draft");
    assert_eq!(host.state.composer.selection(), range);
    assert_eq!(before, fork_picker::draw(&mut host, 70, 21));
    assert!(!TranscriptDisplay::load(&fixture.paths.data_dir).sidebar);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn overview_palette_enforces_owner_and_yields_to_decisions_while_streaming() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.busy = true;
    host.state.composer.set_text("remain unsent");
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(&mut host, "open session overview").await;
    press(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Session overview"));
    host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert!(!host.state.overlay.is_modal() && !host.state.cancelling);
    assert!(host.state.busy);
    host.state.busy = false;
    let original = host.state.workspace_root.clone();
    overview(&mut host).await;
    host.state.workspace_root = original.join("private-target");
    assert!(!draw(&mut host).contains("Session overview"));
    assert!(!host.state.overlay.is_modal());
    host.state.workspace_root = original;
    overview(&mut host).await;
    host.state.session_id = Some(Uuid::new_v4());
    press(&mut host, KeyCode::Enter).await;
    assert!(!host.state.overlay.is_modal());
    host.state.session_id = Some(host.session_id);
    host.state.worker_parent = Some(Uuid::new_v4());
    host.state.open_overview();
    assert!(!host.state.overlay.is_modal());
    host.state.worker_parent = None;
    overview(&mut host).await;
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "ask-first".into(),
        description: None,
    });
    let view = draw(&mut host);
    assert!(view.to_ascii_lowercase().contains("permission required"));
    assert!(!view.contains("Session overview"));
    assert!(!matches!(host.state.overlay, Overlay::Overview(_)));
    assert!(host.state.pending_permission.is_some());
    assert_eq!(host.state.composer.text(), "remain unsent");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn overview_and_welcome_report_live_connection_totals_only_for_the_active_workspace() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(
        &(mcp::entry("private-server", true) + &mcp::entry("private-inactive", false)),
    );
    let mut host = test_host(&fixture).await;
    let welcome = fork_picker::draw(&mut host, 90, 28);
    assert!(welcome.contains("1 MCP connected · /mcps ·"), "{welcome}");
    assert!(welcome.contains(crate::cli::CLI_VERSION));
    overview(&mut host).await;
    let view = fork_picker::draw(&mut host, 72, 22);
    assert!(view.contains("1 of 2 connected") && view.contains("Tools 1 · Prompts 1"));
    for hidden in [
        "private-server",
        "private-inactive",
        "picker_stdio_peer",
        "local-transport-only",
    ] {
        assert!(!welcome.contains(hidden) && !view.contains(hidden));
    }
    press(&mut host, KeyCode::Esc).await;
    let original = host.state.workspace_root.clone();
    host.state.workspace_root = original.join("new");
    assert!(!draw(&mut host).contains("MCP connected"));
    host.state.workspace_root = original;
    assert!(host.runtime.mcp.disconnect("private-server").await);
    assert!(host.sync_mcp_picker());
    assert!(!draw(&mut host).contains("MCP connected"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
