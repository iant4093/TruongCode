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
async fn overview_links_open_only_the_read_only_picker_and_current_tasks() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(3);
        host.state.composer.set_text("keep my draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let before = host.state.view;
        sidebar_tasks(&mut host, "Inspect this item");
        for (label, last) in [
            ("t Tasks", false),
            ("m Servers", false),
            ("t Tasks", true),
            ("m Servers", true),
        ] {
            overview(&mut host).await;
            let mut point = locate(&mut host, label);
            if last {
                point.0 += (label.len() - 1) as u16;
            }
            mouse(&mut host, point, MouseEventKind::Down(MouseButton::Left)).await;
            assert!(matches!(host.state.overlay, Overlay::Overview(_)));
            assert!(!draw(&mut host).contains("Inspect this item"));
            mouse(&mut host, point, MouseEventKind::Up(MouseButton::Left)).await;
            if label.starts_with('t') {
                assert!(matches!(host.state.overlay, Overlay::Todos(_)));
                assert!(draw(&mut host).contains("Inspect this item"));
            } else {
                assert!(matches!(&host.state.overlay,Overlay::Mcp(menu) if menu.status_only()));
                let frame = draw(&mut host);
                assert!(frame.contains("MCP status") && !frame.contains("Ctrl+D"));
            }
            press(&mut host, KeyCode::Esc).await;
            assert!(host.state.overlay.is_none());
            assert_eq!(host.state.composer.text(), "keep my draft");
            assert_eq!(host.state.composer.cursor(), cursor);
            assert_eq!(host.state.view, before);
        }
    }
}

#[tokio::test]
async fn overview_links_require_live_catalog_even_before_the_host_processes_a_disconnect() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    fixture.write_global_config(&mcp::entry("private-server", true));
    let mut host = test_host(&fixture).await;
    overview(&mut host).await;
    assert!(draw(&mut host).contains("1 of 1 connected"));
    let point = locate(&mut host, "m Servers");
    mouse(&mut host, point, MouseEventKind::Down(MouseButton::Left)).await;
    assert!(host.runtime.mcp.disconnect("private-server").await);
    mouse(&mut host, point, MouseEventKind::Up(MouseButton::Left)).await;
    assert!(matches!(host.state.overlay, Overlay::Overview(_)));
    assert!(!draw(&mut host).contains("private-server"));
    host.sync_mcp_picker();
    assert!(draw(&mut host).contains("0 of 1 connected"));
    click(&mut host, "m Servers").await;
    assert!(
        matches!(&host.state.overlay,Overlay::Mcp(menu) if menu.status_only() && menu.rows.iter().all(|r| !r.connected))
    );
    host.runtime.mcp.shutdown().await;
}

#[tokio::test]
async fn overview_links_retire_on_mismatched_clicks_or_changed_private_frames() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Drag, Up};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for event in [
        "move",
        "drag",
        "gap",
        "modified",
        "resize",
        "narrow",
        "short",
        "focus",
        "paste",
        "other",
        "archive",
        "worker",
        "tasks",
        "catalog",
        "disabled",
        "permission",
    ] {
        let mut host = test_host(&fixture).await;
        host.state.composer.set_text("keep me");
        sidebar_tasks(&mut host, "First label");
        overview(&mut host).await;
        let mut point = locate(
            &mut host,
            if event == "catalog" {
                "m Servers"
            } else {
                "t Tasks"
            },
        );
        if event == "gap" {
            point.0 -= 1;
        }
        mouse(&mut host, point, Down(Left)).await;
        let mut up = MouseEvent {
            kind: Up(Left),
            column: point.0,
            row: point.1,
            modifiers: KeyModifiers::NONE,
        };
        match event {
            "move" => up.column += 1,
            "drag" => mouse(&mut host, point, Drag(Left)).await,
            "gap" => {}
            "modified" => up.modifiers = KeyModifiers::ALT,
            "resize" => {
                host.handle_terminal_event(Event::Resize(144, 30)).await;
            }
            "narrow" => {
                assert!(!fork_picker::draw(&mut host, 32, 25).contains("t Tasks"));
            }
            "short" => {
                assert!(!fork_picker::draw(&mut host, 120, 9).contains("t Tasks"));
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("m".into())).await;
            }
            "other" => host.state.session_id = Some(Uuid::new_v4()),
            "archive" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "tasks" => sidebar_tasks(&mut host, "Replacement with same totals"),
            "catalog" => host.state.mcp_overview.as_mut().unwrap().issues += 1,
            "disabled" => host.state.view.mouse_capture = false,
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "requested.txt".into(),
                description: None,
            }),
            _ => unreachable!(),
        }
        host.handle_terminal_event(Event::Mouse(up)).await;
        assert!(
            !matches!(host.state.overlay, Overlay::Mcp(_) | Overlay::Todos(_)),
            "{event}"
        );
        assert_eq!(host.state.composer.text(), "keep me", "{event}");
    }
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

fn locate(host: &mut Host, text: &str) -> (u16, u16) {
    let screen = draw(host);
    let pos = screen[..screen
        .find(text)
        .unwrap_or_else(|| panic!("missing {text}: {screen}"))]
        .chars()
        .count() as u16;
    (pos % 142, pos / 142)
}

async fn mouse(host: &mut Host, point: (u16, u16), kind: MouseEventKind) {
    host.handle_terminal_event(Event::Mouse(MouseEvent {
        kind,
        column: point.0,
        row: point.1,
        modifiers: KeyModifiers::NONE,
    }))
    .await;
}

async fn click(host: &mut Host, text: &str) {
    let point = locate(host, text);
    mouse(host, point, MouseEventKind::Down(MouseButton::Left)).await;
    assert_eq!(locate(host, text), point);
    mouse(host, point, MouseEventKind::Up(MouseButton::Left)).await;
}

fn add_meter_step(host: &mut Host) {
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
}

#[tokio::test]
async fn usage_scope_marks_only_recorded_prices_and_observed_cache_reads() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.view.sidebar = true;
    let model = host.state.model_id.clone();
    let initial = draw(&mut host);
    assert!(initial.contains("Tracked cost     —") && initial.contains("Cache read       —"));
    assert!(!initial.contains("no hits"));
    let unpriced = Uuid::new_v4();
    for _ in 0..2 {
        host.state.usage_step(
            unpriced,
            &model,
            TokenUsage {
                input_tokens: 12,
                output_tokens: 4,
                cache_write_tokens: 8,
                cache_read_tokens: 0,
            },
            0.0,
        );
    }
    let cold = draw(&mut host);
    for label in [
        "Last context     <1% · 24 tok",
        "Cache read       0% · no hits",
        "Tracked cost     —",
        "Total            tok 24",
    ] {
        assert!(cold.contains(label), "{label}");
    }
    add_meter_step(&mut host);
    let warm = draw(&mut host);
    for label in [
        "Last context     <1% · 450 tok",
        "Cache read       50%",
        "Tracked cost     $0.2500 partial",
        "Total            tok 474",
    ] {
        assert!(warm.contains(label), "{label}");
    }
    assert!(!warm.contains("no hits"));
    assert!(host
        .state
        .usage_details()
        .contains("1 step without a reported price · partial cost"));
    host.state.usage.missed();
    let missed = draw(&mut host);
    for label in [
        "Session usage · incomplete",
        "Last context     Not reported",
        "Cache read       —",
        "Recorded         tok ≥474",
        "Tracked cost     $0.2500 partial",
    ] {
        assert!(missed.contains(label), "{label}");
    }
    host.state.mini_replay = Some(1);
    overview(&mut host).await;
    let mini = draw(&mut host);
    assert!(mini.contains("Session usage · partial display"));
    assert!(mini.contains("Displayed        tok ≥474"));
    assert!(!mini.contains("Total            tok"));
    for (w, h) in [(48, 21), (27, 12), (14, 8), (1, 1)] {
        let frame = fork_picker::draw(&mut host, w, h);
        assert!(!frame.contains("no hits"));
        assert!(matches!(host.state.overlay, Overlay::Overview(_)));
    }
}

#[tokio::test]
async fn usage_scope_never_promotes_a_missing_price_to_free_or_truncates_a_tiny_subtotal() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.view.sidebar = true;
    let model = host.state.model_id.clone();
    let usage = TokenUsage {
        input_tokens: 2,
        output_tokens: 1,
        ..Default::default()
    };
    host.state
        .usage_step(Uuid::new_v4(), &model, usage, 0.000001);
    host.state.usage_step(Uuid::new_v4(), &model, usage, 0.0);
    let subtotal = draw(&mut host);
    assert!(subtotal.contains("Tracked cost     <$0.0001 partial"));
    assert!(!subtotal.contains("Tracked cost     $0.0000"));
    host.state
        .usage_step(Uuid::new_v4(), &model, usage, f64::NAN);
    let invalid = draw(&mut host);
    assert!(invalid.contains("Tracked cost     cost unavailable"));
    assert!(!invalid.contains("partial"));
    host.new_session();
    let fresh = draw(&mut host);
    assert!(fresh.contains("Tracked cost     —"));
    assert!(!fresh.contains("incomplete") && !fresh.contains("partial"));
    add_meter_step(&mut host);
    let current = draw(&mut host);
    assert!(current.contains("Tracked cost     $0.2500"));
    assert!(!current.contains("partial"));
}

#[tokio::test]
async fn usage_meter_opens_only_a_transient_overview_from_painted_values() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(8);
        add_meter_step(&mut host);
        host.state.composer.set_text("unchanged draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let prior = host.state.view;
        for target in ["ctx <1%", "tok 450", "$0.2500"] {
            if mini && !target.starts_with("ctx") {
                assert!(!draw(&mut host).contains(target));
                continue;
            }
            let point = locate(&mut host, target);
            assert_eq!(point.1, 0);
            click(&mut host, target).await;
            assert!(
                matches!(host.state.overlay, Overlay::Overview(_)),
                "{target}"
            );
            let frame = draw(&mut host);
            assert!(
                frame.contains("Last context")
                    && frame.contains("Tracked cost")
                    && frame.contains("50%")
            );
            press(&mut host, KeyCode::Esc).await;
            assert!(host.state.overlay.is_none());
            assert_eq!(host.state.view, prior);
            assert_eq!(host.state.composer.text(), "unchanged draft");
            assert_eq!(host.state.composer.cursor(), cursor);
        }
    }
}

#[tokio::test]
async fn status_cost_hides_only_inexact_prefixes_and_never_enables_a_short_price() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Up};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for (amounts, expected, allowed) in [
        ([0.125, 0.1251], "$0.2501", &["$0.2501"][..]),
        ([0.0, 0.2501], "$0.2501", &["$0.2501"]),
        ([0.0, 0.000001], "<$0.0001", &["<$0.0001"]),
        ([0.0, 10.0], "$10.0000", &["$10.0000", "$10"]),
        ([0.0, 0.25], "$0.2500", &["$0.2500", "$0.25"]),
    ] {
        let mut host = test_host(&fixture).await;
        add_status_steps(&mut host, amounts);
        let mut first_full = None;
        let mut short = false;
        for width in 40..=130 {
            let frame = fork_picker::draw(&mut host, width, 29);
            let header: String = frame.chars().take(usize::from(width)).collect();
            if !header.contains('$') {
                assert!(first_full.is_none(), "{header}");
                assert!(!header.contains("partial"), "{header}");
                continue;
            }
            assert_eq!(header.contains("partial "), amounts[0] == 0.0, "{header}");
            let price = header
                .split(|ch: char| !ch.is_ascii_digit() && !matches!(ch, '<' | '$' | '.'))
                .find(|text| text.contains('$'))
                .unwrap();
            assert!(allowed.contains(&price), "{header}");
            if price == expected {
                if first_full.is_none() {
                    first_full = Some(width);
                    let x = header.split_once('$').unwrap().0.chars().count() as u16;
                    mouse(&mut host, (x, 0), Down(Left)).await;
                    mouse(&mut host, (x, 0), Up(Left)).await;
                    assert!(
                        matches!(host.state.overlay, Overlay::Overview(_)),
                        "{header}"
                    );
                    press(&mut host, KeyCode::Esc).await;
                }
            } else {
                short = true;
                assert!(first_full.is_none());
                let x = header.split_once('$').unwrap().0.chars().count() as u16;
                mouse(&mut host, (x, 0), Down(Left)).await;
                mouse(&mut host, (x, 0), Up(Left)).await;
                assert!(host.state.overlay.is_none(), "{header}");
            }
        }
        assert!(first_full.is_some(), "{expected}");
        assert_eq!(short, allowed.len() > 1, "{expected}");
    }
}

fn add_status_steps(host: &mut Host, amounts: [f64; 2]) {
    let model = host.state.model_id.clone();
    for amount in amounts {
        host.state.usage_step(
            Uuid::new_v4(),
            &model,
            TokenUsage {
                input_tokens: 10,
                output_tokens: 2,
                ..Default::default()
            },
            amount,
        );
    }
}

#[tokio::test]
async fn status_cost_disarms_a_press_when_coverage_changes_or_a_tab_preview_takes_the_header() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Moved, Up};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    host.rename_session(
        first,
        "Review this long title before returning to the previous chat".into(),
    );
    host.state.composer.set_text("parked draft");
    live_turns::new_tab(&mut host).await;
    // Install the same workspace-bound store used by real title hovers.
    host.restore_open_tabs();
    host.state.view.vertical_tabs = true;
    host.state.view.tab_width = 24;
    host.state.composer.set_text("keep draft");
    add_status_steps(&mut host, [0.125, 0.125]);
    let totals = host.state.tokens;
    let point = locate(&mut host, "$0.2500");
    mouse(&mut host, point, Down(Left)).await;
    // The same model, tokens and cost were restored, but one step no
    // longer reports a price. The displayed receipt is now different.
    host.state.tokens = Default::default();
    host.state.usage.reset();
    host.state.bind_usage(&host.runner);
    add_status_steps(&mut host, [0.0, 0.25]);
    assert_eq!(host.state.tokens, totals);
    mouse(&mut host, point, Up(Left)).await;
    assert!(host.state.overlay.is_none());
    let point = locate(&mut host, "partial $0.2500");
    mouse(&mut host, (8, 2), Moved).await;
    assert_eq!(host.state.hovered_tab().map(|(_, tab)| tab.id), Some(first));
    assert!(host.finish_tab_hover((142, 29).into()));
    let header: String = draw(&mut host).chars().take(142).collect();
    assert!(
        header.contains("Tab 1") && !header.contains('$'),
        "{header}"
    );
    mouse(&mut host, point, Down(Left)).await;
    mouse(&mut host, point, Up(Left)).await;
    assert!(host.state.overlay.is_none());
    mouse(&mut host, point, Moved).await;
    click(&mut host, "partial $0.2500").await;
    assert!(matches!(host.state.overlay, Overlay::Overview(_)));
    assert_eq!(host.state.composer.text(), "keep draft");
}

#[tokio::test]
async fn usage_meter_skips_blank_cells_partial_prices_and_unpainted_lookalikes() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    add_meter_step(&mut host);
    host.state.session_title = "ctx <1%".into();
    let frame = draw(&mut host);
    let header: String = frame.chars().take(142).collect();
    let start = header.split_once("ctx <1%").unwrap().0.chars().count();
    let lookalike = header.rsplit_once("ctx <1%").unwrap().0.chars().count();
    assert!(lookalike > start);
    let gap = header.split_once("$0.2500").unwrap().0.chars().count() - 1;
    for col in [start - 1, gap, lookalike] {
        let point = (col as u16, 0);
        mouse(&mut host, point, MouseEventKind::Down(MouseButton::Left)).await;
        mouse(&mut host, point, MouseEventKind::Up(MouseButton::Left)).await;
        assert!(host.state.overlay.is_none(), "{col}: {header}");
    }

    let mut clipped = false;
    for width in 40..100 {
        let frame = fork_picker::draw(&mut host, width, 29);
        let header: String = frame.chars().take(usize::from(width)).collect();
        if let Some((prefix, _)) = header.split_once("$0.25") {
            if !header.contains("$0.2500") {
                clipped = true;
                let point = (prefix.chars().count() as u16, 0);
                mouse(&mut host, point, MouseEventKind::Down(MouseButton::Left)).await;
                mouse(&mut host, point, MouseEventKind::Up(MouseButton::Left)).await;
                assert!(host.state.overlay.is_none(), "{header}");
                break;
            }
        }
    }
    assert!(clipped);
    click(&mut host, "50% cached").await;
    assert!(matches!(host.state.overlay, Overlay::Overview(_)));
}

#[tokio::test]
async fn usage_meter_requires_a_matching_cell_owner_route_and_unchanged_reading() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Drag, Up};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for scenario in [
        "miss",
        "drag",
        "modified",
        "resize",
        "repaint",
        "focus",
        "other chat",
        "archive",
        "route",
        "usage",
        "hidden",
        "worker",
        "palette",
    ] {
        let mut host = test_host(&fixture).await;
        add_meter_step(&mut host);
        host.state.composer.set_text("keep this");
        let point = locate(&mut host, "ctx <1%");
        let mut up = MouseEvent {
            kind: Up(Left),
            column: point.0,
            row: point.1,
            modifiers: KeyModifiers::NONE,
        };
        mouse(&mut host, point, Down(Left)).await;
        match scenario {
            "miss" => up.column += 1,
            "drag" => mouse(&mut host, point, Drag(Left)).await,
            "modified" => up.modifiers = KeyModifiers::ALT,
            "resize" => {
                host.handle_terminal_event(Event::Resize(140, 32)).await;
                draw(&mut host);
            }
            "repaint" => {
                fork_picker::draw(&mut host, 140, 29);
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "other chat" => host.state.session_id = Some(Uuid::new_v4()),
            "archive" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "route" => host.state.model_id = "other name".to_owned(),
            "usage" => add_meter_step(&mut host),
            "hidden" => host.state.view.mouse_capture = false,
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "palette" => host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await,
            _ => unreachable!(),
        }
        host.handle_terminal_event(Event::Mouse(up)).await;
        assert!(
            !matches!(host.state.overlay, Overlay::Overview(_)),
            "{scenario}"
        );
        assert_eq!(host.state.composer.text(), "keep this");
    }
}

// Send both strokes through the host so wide layout changes actually go
// through its settings writer, as they do in a terminal.
async fn sidebar_chord(host: &mut Host) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('x'),
        KeyModifiers::CONTROL,
    )))
    .await;
    press(host, KeyCode::Char('b')).await;
}

fn remap_sidebar(fixture: &TuiFixture) {
    let dir = &fixture.paths.data_dir;
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("tui-keys.json"),
        r#"{"keybinds":{"session.fork":"none","session.sidebar.toggle":"<leader>b"}}"#,
    )
    .unwrap();
}

#[tokio::test]
async fn remapped_sidebar_preserves_the_wide_preference_on_short_narrow_and_mini_frames() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    remap_sidebar(&fixture);
    let mut host = test_host(&fixture).await;
    let saved = fixture.paths.data_dir.join("tui-view.json");
    host.state.composer.set_text("unchanged");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    for enabled in [false, true] {
        assert_eq!(host.state.view.sidebar, enabled);
        for (width, height, mini) in [(120, 28, false), (121, 13, false), (150, 32, true)] {
            host.state.mini_replay = mini.then_some(4);
            let before = std::fs::read(&saved).ok();
            let view = host.state.view;
            assert!(!fork_picker::draw(&mut host, width, height).contains("Session usage"));
            sidebar_chord(&mut host).await;
            assert!(
                matches!(host.state.overlay, Overlay::Overview(_)),
                "{width} x {height}"
            );
            assert!(fork_picker::draw(&mut host, width, height).contains("Session overview"));
            press(&mut host, KeyCode::Esc).await;
            assert!(host.state.overlay.is_none());
            assert_eq!(host.state.view, view);
            assert_eq!(std::fs::read(&saved).ok(), before);
            assert_eq!(host.state.composer.text(), "unchanged");
            assert_eq!(host.state.composer.cursor(), cursor);
        }
        host.state.mini_replay = None;
        let frame = fork_picker::draw(&mut host, 121, 28);
        assert_eq!(frame.contains("Session usage"), enabled);
        sidebar_chord(&mut host).await;
        assert!(host.state.overlay.is_none());
        assert_eq!(host.state.view.sidebar, !enabled);
        assert_eq!(
            host.state.view,
            TranscriptDisplay::load(&fixture.paths.data_dir)
        );
    }
}

#[tokio::test]
async fn remapped_sidebar_rejects_stale_draws_workers_and_interrupted_shortcuts() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    remap_sidebar(&fixture);
    for reason in ["owner", "focus", "resize", "worker", "prompt", "modal"] {
        let mut host = test_host(&fixture).await;
        host.state.composer.set_text("d");
        fork_picker::draw(&mut host, 142, 29);
        let before = host.state.view;
        match reason {
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(80, 24)).await;
            }
            "prompt" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "requested.txt".into(),
                description: None,
            }),
            "modal" => host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await,
            _ => unreachable!(),
        }
        sidebar_chord(&mut host).await;
        assert!(
            !matches!(host.state.overlay, Overlay::Overview(_)),
            "{reason}"
        );
        assert_eq!(host.state.view, before, "{reason}");
        if reason == "prompt" {
            assert!(host.state.pending_permission.is_some());
        }
        assert_eq!(host.state.composer.text(), "d", "{reason}");
    }
}

#[tokio::test]
async fn sidebar_folds_survive_palette_focus_and_new_chats_but_never_hide_overview_details() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let before = host.state.view;
    host.state.change_view(Setting::Sidebar, false);
    host.persist_view(before, false, false);
    let file = fixture.paths.data_dir.join("tui-view.json");
    let initial = std::fs::read_to_string(&file).unwrap();
    assert!(!initial.contains("_folded"));
    host.state.composer.set_text("FOLD_DRAFT_SECRET");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    assert!(draw(&mut host).contains("View server status"));
    click(&mut host, "Tasks").await;
    click(&mut host, "MCP servers").await;
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("sidebar_servers_folded") && saved.contains("sidebar_tasks_folded"));
    assert!(!saved.contains("FOLD_DRAFT_SECRET") && !saved.contains(&host.session_id.to_string()));
    let folded = |host: &mut Host| {
        let frame = fork_picker::draw(host, 190, 32);
        assert!(
            frame.contains("▸ Tasks") && frame.contains("▸ MCP servers"),
            "{frame}"
        );
        assert!(!frame.contains("No live task list") && !frame.contains("No configured servers"));
    };
    folded(&mut host);
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    assert!(matches!(host.state.overlay, Overlay::Palette(_)));
    folded(&mut host);
    assert!(host.state.sidebar.panel.is_none());
    press(&mut host, KeyCode::Esc).await;
    host.handle_terminal_event(Event::FocusLost).await;
    folded(&mut host);
    assert!(host.state.sidebar.panel.is_none());
    host.handle_terminal_event(Event::FocusGained).await;
    overview(&mut host).await;
    let drawer = fork_picker::draw(&mut host, 72, 26);
    assert!(drawer.contains("No live task list") && drawer.contains("No configured servers"));
    press(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "FOLD_DRAFT_SECRET");
    assert_eq!(host.state.composer.cursor(), cursor);
    let previous = host.session_id;
    host.new_session();
    assert_ne!(previous, host.session_id);
    folded(&mut host);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);
    submit_draft(&mut host, "/settings sidebar").await;
    assert!(draw(&mut host).contains("On, both folded"));
    host_key(&mut host, KeyCode::Char('r'), KeyModifiers::CONTROL).await;
    press(&mut host, KeyCode::Enter).await;
    assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);
    let prompt = draw(&mut host);
    assert!(
        prompt.contains("Current · On, both folded") && prompt.contains("Enter Reset this setting"),
        "{prompt}"
    );
    press(&mut host, KeyCode::Enter).await;
    assert!(!host.state.view.sidebar);
    assert_eq!(host.state.sidebar_folds(), Default::default());
    assert!(!std::fs::read_to_string(&file).unwrap().contains("_folded"));
}

#[tokio::test]
async fn sidebar_folds_merge_independent_edits_and_preserve_malformed_or_busy_settings() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let dir = &fixture.paths.data_dir;
    let file = dir.join("tui-view.json");
    let mut initial = host.state.view;
    initial.sidebar = true;
    initial.save(dir, None).unwrap();
    host.state.view = initial;
    let mut other = initial;
    other.hide_tool_details = true;
    other.sidebar_servers_folded = true;
    other.save(dir, Some(initial)).unwrap();
    click(&mut host, "Tasks").await;
    let saved = TranscriptDisplay::load(dir);
    assert!(saved.hide_tool_details && saved.sidebar_servers_folded && saved.sidebar_tasks_folded);
    assert_eq!(saved.value(Setting::Sidebar), "On, both folded");

    host.state.view = saved;
    let point = locate(&mut host, "▸ MCP servers");
    mouse(&mut host, point, MouseEventKind::Down(MouseButton::Left)).await;
    host.state.view.sidebar_tasks_folded = false;
    mouse(&mut host, point, MouseEventKind::Up(MouseButton::Left)).await;
    assert!(host.state.view.sidebar_servers_folded);
    assert_eq!(TranscriptDisplay::load(dir), saved);
    let lock =
        crate::tui::preference_store::StoreLock::acquire(&dir.join(".tui-view.lock")).unwrap();
    click(&mut host, "MCP servers").await;
    assert!(!host.state.view.sidebar_servers_folded);
    assert_eq!(TranscriptDisplay::load(dir), saved);
    assert!(draw(&mut host).contains("Could not save display preferences"));
    drop(lock);
    let bad = r#"{"sidebar":true,"sidebar_tasks_folded":"not a boolean"}"#;
    std::fs::write(&file, bad).unwrap();
    assert_eq!(TranscriptDisplay::load(dir), TranscriptDisplay::default());
    click(&mut host, "Tasks").await;
    assert!(host.state.view.sidebar_tasks_folded);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), bad);
}

#[tokio::test]
async fn painted_sidebar_headings_fold_independently_and_only_details_reveal_reviewed_rows() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&mcp::entry("private-server", true));
    let mut host = test_host(&fixture).await;
    host.state.change_view(Setting::Sidebar, false);
    host.handle_agent_event(AgentEvent::TodoListUpdated {
        session_id: host.session_id,
        todos: vec![TodoItem {
            id: "private-id".into(),
            content: "Review the release notes".into(),
            status: TodoStatus::InProgress,
        }],
    });
    host.state.composer.set_text("unsent draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let screen = draw(&mut host);
    assert!(!screen.contains("Review the release notes") && !screen.contains("private-server"));
    assert!(screen.contains("1 in progress") && screen.contains("Tools 1"));
    click(&mut host, "MCP servers").await;
    let screen = draw(&mut host);
    assert!(screen.contains("▸ MCP servers · 1/1 connected") && !screen.contains("Tools 1"));
    click(&mut host, "Tasks ·").await;
    let screen = draw(&mut host);
    assert!(screen.contains("▸ Tasks · 0 of 1 complete") && !screen.contains("1 in progress"));
    assert!(screen.contains("▸ MCP servers") && !screen.contains("View server status"));
    click(&mut host, "MCP servers").await;
    assert!(!draw(&mut host).contains("View tasks"));
    click(&mut host, "View server status").await;
    assert!(matches!(&host.state.overlay,Overlay::Mcp(menu) if menu.status_only()));
    assert!(draw(&mut host).contains("MCP status"));
    press(&mut host, KeyCode::Enter).await;
    press(&mut host, KeyCode::Esc).await;
    assert_eq!(host.runtime.mcp.servers().len(), 1);
    click(&mut host, "Tasks ·").await;
    click(&mut host, "View tasks").await;
    assert!(matches!(host.state.overlay, Overlay::Todos(_)));
    assert!(draw(&mut host).contains("Review the release notes"));
    press(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "unsent draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn dock_clicks_require_matching_current_geometry_focus_and_owner() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Drag, Up};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.change_view(Setting::Sidebar, false);
    host.state.composer.set_text("unsent");
    let point = locate(&mut host, "View server status");
    mouse(&mut host, point, Up(Left)).await;
    assert!(host.state.overlay.is_none());
    for interrupted in [
        Event::Resize(142, 29),
        Event::FocusLost,
        Event::Mouse(MouseEvent {
            kind: Drag(Left),
            column: point.0,
            row: point.1,
            modifiers: KeyModifiers::NONE,
        }),
    ] {
        draw(&mut host);
        mouse(&mut host, point, Down(Left)).await;
        host.handle_terminal_event(interrupted).await;
        draw(&mut host);
        mouse(&mut host, point, Up(Left)).await;
        assert!(host.state.overlay.is_none());
        host.handle_terminal_event(Event::FocusGained).await;
    }
    draw(&mut host);
    mouse(&mut host, point, Down(Left)).await;
    mouse(&mut host, (point.0 + 1, point.1), Up(Left)).await;
    assert!(host.state.overlay.is_none());
    draw(&mut host);
    mouse(&mut host, point, Down(Left)).await;
    fork_picker::draw(&mut host, 119, 29);
    draw(&mut host);
    mouse(&mut host, point, Up(Left)).await;
    assert!(host.state.overlay.is_none());
    host.state.view.mouse_capture = false;
    assert!(!draw(&mut host).contains("View server status"));
    mouse(&mut host, point, Down(Left)).await;
    host.state.view.mouse_capture = true;
    draw(&mut host);
    mouse(&mut host, point, Up(Left)).await;
    assert!(host.state.overlay.is_none());
    draw(&mut host);
    mouse(&mut host, point, Down(Left)).await;
    host.runtime
        .repository
        .set_session_archived(host.session_id, true)
        .unwrap();
    mouse(&mut host, point, Up(Left)).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "unsent");
}

#[tokio::test]
async fn overview_details_wait_for_paint_and_remain_read_only_through_focus_and_archive() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("draft");
    overview(&mut host).await;
    press(&mut host, KeyCode::Char('m')).await;
    assert!(matches!(&host.state.overlay, Overlay::Overview(_)));
    assert!(draw(&mut host).contains("m Servers"));
    host.handle_terminal_event(Event::FocusLost).await;
    press(&mut host, KeyCode::Char('m')).await;
    assert!(matches!(&host.state.overlay, Overlay::Overview(_)));
    host.handle_terminal_event(Event::FocusGained).await;
    press(&mut host, KeyCode::Char('m')).await;
    assert!(matches!(&host.state.overlay, Overlay::Overview(_)));
    draw(&mut host);
    press(&mut host, KeyCode::Char('m')).await;
    assert!(matches!(&host.state.overlay,Overlay::Mcp(menu) if menu.status_only()));
    press(&mut host, KeyCode::Esc).await;
    overview(&mut host).await;
    draw(&mut host);
    host.runtime
        .repository
        .set_session_archived(host.session_id, true)
        .unwrap();
    press(&mut host, KeyCode::Char('t')).await;
    assert!(matches!(&host.state.overlay, Overlay::Overview(_)));
    assert_eq!(host.state.composer.text(), "draft");
}

#[tokio::test]
async fn sidebar_health_matches_status_and_excludes_a_connected_but_ambiguous_peer() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&format!(
        "{}{}{}{}\n[mcp.servers.missing]\ntransport='stdio'\nenabled=true\ncommand='unknown-command-private'\n",
        mcp::entry("private-server", true),
        mcp::entry("private-disabled", false),
        mcp::entry("shared-id", true),
        mcp::entry(" shared-id", false),
    ));
    let mut host = test_host(&fixture).await;
    host.state.change_view(Setting::Sidebar, false);
    assert_eq!(host.runtime.mcp.servers().len(), 2);
    let status = host.mcp_status_summary();
    assert!(status.contains("1/5 connected · 3 issues"), "{status}");
    let expanded = draw(&mut host);
    assert!(
        expanded.contains("1 of 5 connected · 3 issues"),
        "{expanded}"
    );
    assert!(expanded.contains("Tools 1 · Prompts 1"));
    click(&mut host, "MCP servers").await;
    let folded = draw(&mut host);
    assert!(
        folded.contains("▸ MCP servers · 1/5 · 3 issues"),
        "{folded}"
    );
    // A tool error can invalidate credentials without a catalog event.
    // Stale cached totals must refresh even with no picker on screen.
    let cache = host.state.mcp_overview.as_mut().unwrap();
    cache.issues = 1;
    cache.connected = 0;
    assert!(draw(&mut host).contains("0/5 · 1 issue "));
    host.refresh_mcp_auth_status();
    let refreshed = draw(&mut host);
    assert!(refreshed.contains("1/5 · 3 issues"));
    assert!(host.runtime.mcp.disconnect("private-server").await);
    assert!(host.sync_mcp_picker());
    let changed = draw(&mut host);
    assert!(changed.contains("0/5 · 3 issues"), "{changed}");
    for screen in [expanded, folded, refreshed, changed] {
        for hidden in [
            "private-server",
            "private-disabled",
            "shared-id",
            "missing",
            "unknown-command",
            "picker_stdio_peer",
        ] {
            assert!(!screen.contains(hidden), "{hidden}: {screen}");
        }
    }
    click(&mut host, "MCP servers").await;
    assert!(draw(&mut host).contains("Tools 0 · Prompts 0"));
    click(&mut host, "View server status").await;
    assert!(
        matches!(&host.state.overlay, Overlay::Mcp(menu) if menu.status_only()
        && menu.rows.iter().filter(|row|row.issue.is_some()).count()==3
        && menu.rows.iter().all(|row| !row.connected))
    );
    assert!(provider.turn_requests().is_empty());
    host.runtime.mcp.shutdown().await;
    provider.shutdown();
}

fn sidebar_tasks(host: &mut Host, first: &str) {
    let todos = (0..10)
        .map(|i| {
            let content = match i {
                0 => first.to_owned(),
                1 => "team-marker".to_owned(),
                2 => "private\u{1b}]52;bad\u{7}".into(),
                3 => "界".repeat(20),
                _ => format!("safe item {i}"),
            };
            TodoItem {
                content,
                status: [
                    TodoStatus::InProgress,
                    TodoStatus::Completed,
                    TodoStatus::Cancelled,
                    TodoStatus::Pending,
                ][i % 4],
                id: format!("raw-task-id-{i}"),
            }
        })
        .collect();
    host.handle_agent_event(AgentEvent::TodoListUpdated {
        session_id: host.session_id,
        todos,
    });
}

#[tokio::test]
async fn sidebar_task_labels_need_a_current_click_and_never_replace_the_server_controls() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.change_view(Setting::Sidebar, false);
    host.state.composer.set_text("keep draft");
    sidebar_tasks(&mut host, "Write the changelog");
    let first = draw(&mut host);
    assert!(
        first.contains("Show task labels")
            && !first.contains("Write the changelog")
            && !first.contains("team-marker"),
        "{first}"
    );
    // A setting saved after the list arrived must be honored on disclosure.
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "MY_TASK",
            "team-marker",
            EnvSecretScope::Project,
        )
        .unwrap();
    click(&mut host, "Show task labels").await;
    let full = draw(&mut host);
    for included in [
        "Hide task labels",
        "[>] Write the changelog",
        "[x] [label hidden]",
        "[-] [label hidden]",
        "[ ] 界",
        "+3 more",
        "safe item 6",
        "MCP servers",
        "View server status",
        "keep draft",
    ] {
        assert!(full.contains(included), "{included}\n{full}");
    }
    for denied in [
        "safe item 7",
        "team-marker",
        "raw-task-id",
        "52;bad",
        "tui-test-key",
    ] {
        assert!(!full.contains(denied), "{full}");
    }
    assert!(!format!("{:?}", host.state.sidebar).contains("changelog"));
    click(&mut host, "Hide task labels").await;
    assert!(!draw(&mut host).contains("Write the changelog"));
    click(&mut host, "Show task labels").await;
    click(&mut host, "Tasks ·").await;
    let folded = draw(&mut host);
    assert!(
        !folded.contains("changelog")
            && !folded.contains("Show task labels")
            && folded.contains("▸ Tasks")
    );
    click(&mut host, "Tasks ·").await;
    assert!(!draw(&mut host).contains("Write the changelog"));
    host.state.view.hide_tool_details = true;
    assert!(!draw(&mut host).contains("Show task labels"));
    assert_eq!(host.state.composer.text(), "keep draft");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn sidebar_task_labels_do_not_follow_replacements_interruptions_or_other_owners() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Up};
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.change_view(Setting::Sidebar, false);
    sidebar_tasks(&mut host, "First list");
    let spot = locate(&mut host, "Show task labels");
    mouse(&mut host, spot, Down(Left)).await;
    sidebar_tasks(&mut host, "Next list");
    draw(&mut host);
    mouse(&mut host, spot, Up(Left)).await;
    assert!(!draw(&mut host).contains("Next list"));
    for event in [
        "replace",
        "resize",
        "blur",
        "overlay",
        "short",
        "no mouse",
        "workspace",
        "decision",
    ] {
        click(&mut host, "Show task labels").await;
        assert!(draw(&mut host).contains("Next list"), "{event}");
        match event {
            "replace" => sidebar_tasks(&mut host, "Next list"),
            "resize" => {
                host.handle_terminal_event(Event::Resize(142, 29)).await;
            }
            "blur" => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "overlay" => {
                host.state.open_palette();
                assert!(!draw(&mut host).contains("Next list"));
                host.state.close_overlay();
            }
            "short" => {
                assert!(!fork_picker::draw(&mut host, 142, 12).contains("Next list"));
            }
            "no mouse" => {
                host.state.view.mouse_capture = false;
                assert!(!draw(&mut host).contains("Next list"));
                host.state.view.mouse_capture = true;
            }
            "workspace" => {
                let root = host.state.workspace_root.clone();
                host.state.workspace_root = root.join("other");
                assert!(!draw(&mut host).contains("Next list"));
                host.state.workspace_root = root;
            }
            _ => {
                host.state.view.hide_tool_details = true;
                assert!(!draw(&mut host).contains("Next list"));
                host.state.view.hide_tool_details = false;
            }
        }
        let after = draw(&mut host);
        assert!(
            !after.contains("Next list") && after.contains("Show task labels"),
            "{event} {after}"
        );
    }
    let point = locate(&mut host, "Show task labels");
    mouse(&mut host, point, Down(Left)).await;
    host.runtime
        .repository
        .set_session_archived(host.session_id, true)
        .unwrap();
    draw(&mut host);
    mouse(&mut host, point, Up(Left)).await;
    assert!(!draw(&mut host).contains("Next list"));
    assert!(host.state.overlay.is_none());
}

#[tokio::test]
async fn sidebar_server_labels_are_explicit_bounded_and_filtered_against_newly_saved_values() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let names = [
        "alpha-tools",
        "beta-web",
        "gamma-credential",
        "my-api-key",
        "overly-long-local-server-name",
        "public-dev",
        "seventh",
    ];
    fixture.write_global_config(
        &names
            .iter()
            .map(|name| mcp::entry(name, *name == "alpha-tools"))
            .collect::<String>(),
    );
    fixture.write_workspace_file(
        "opencode.toml",
        &(fixture.read_workspace_file("opencode.toml") + &mcp::entry("untrusted", true)),
    );
    let mut host = test_host(&fixture).await;
    host.restore_open_tabs();
    host.state.change_view(Setting::Sidebar, false);
    host.state.composer.set_text("quiet draft");
    let point = locate(&mut host, "Show server labels");
    mouse(&mut host, point, MouseEventKind::Moved).await;
    let initial = draw(&mut host);
    assert!(
        initial.contains("1 of 7 connected") && initial.contains("Show server labels · +1 more"),
        "{initial}"
    );
    for name in names {
        assert!(!initial.contains(name));
    }
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "MY_SERVER",
            "gamma-credential",
            EnvSecretScope::Project,
        )
        .unwrap();
    click(&mut host, "Show server labels").await;
    let full = draw(&mut host);
    for value in [
        "Hide server labels · +1 more",
        "Connected · alpha-tools",
        "Disabled  · beta-web",
        "Disabled  · Server #3",
        "Disabled  · Server #4",
        "Disabled  · Server #5",
        "Disabled  · public-dev",
        "View server status",
    ] {
        assert!(full.contains(value), "{value} in {full}");
    }
    for value in [
        "gamma-credential",
        "my-api-key",
        "overly-long",
        "seventh",
        "untrusted",
        "picker_stdio_peer",
        "local-transport-only",
    ] {
        assert!(!full.contains(value));
    }
    let debug = format!("{:?}", host.state.sidebar);
    assert!(!debug.contains("alpha-tools") && !debug.contains("public-dev"));
    click(&mut host, "Hide server labels").await;
    assert!(!draw(&mut host).contains("alpha-tools"));
    click(&mut host, "Show server labels").await;
    press(&mut host, KeyCode::Char('!')).await;
    let hidden = draw(&mut host);
    assert!(hidden.contains("quiet draft!") && !hidden.contains("alpha-tools"));
    click(&mut host, "Show server labels").await;
    click(&mut host, "MCP servers").await;
    assert!(!draw(&mut host).contains("alpha-tools"));
    click(&mut host, "MCP servers").await;
    assert!(draw(&mut host).contains("Show server labels"));
    assert!(host
        .runtime
        .mcp
        .servers()
        .iter()
        .all(|s| s.name == "alpha-tools"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn sidebar_server_labels_reject_catalog_or_registration_changes_and_retire_with_the_frame() {
    use MouseButton::Left;
    use MouseEventKind::{Down, Up};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let config = mcp::entry("shown-once", true) + &mcp::entry("disabled", false);
    fixture.write_global_config(&config);
    let mut host = test_host(&fixture).await;
    host.restore_open_tabs();
    host.state.change_view(Setting::Sidebar, false);
    let p = locate(&mut host, "Show server labels");
    mouse(&mut host, p, Down(Left)).await;
    fixture.write_global_config(&config.replace("disabled", "adjusted"));
    mouse(&mut host, p, Up(Left)).await;
    assert!(!draw(&mut host).contains("shown-once"));
    fixture.write_global_config(&config);
    click(&mut host, "Show server labels").await;
    assert!(draw(&mut host).contains("Connected · shown-once"));
    assert!(host.runtime.mcp.disconnect("shown-once").await);
    assert!(host.sync_mcp_picker());
    let after = draw(&mut host);
    assert!(after.contains("0 of 2 connected") && !after.contains("shown-once"));
    click(&mut host, "Show server labels").await;
    assert!(draw(&mut host).contains("Offline   · shown-once"));
    assert!(!fork_picker::draw(&mut host, 142, 28).contains("shown-once"));
    assert!(!draw(&mut host).contains("shown-once"));
    click(&mut host, "Show server labels").await;
    host.state.view.hide_tool_details = true;
    let private = draw(&mut host);
    assert!(!private.contains("shown-once") && !private.contains("server labels"));
    host.state.view.hide_tool_details = false;
    assert!(!draw(&mut host).contains("shown-once"));
    mouse(&mut host, p, Down(Left)).await;
    host.state.model_id.push_str("-changed");
    mouse(&mut host, p, Up(Left)).await;
    assert!(!draw(&mut host).contains("shown-once"));
    assert!(host.runtime.mcp.servers().is_empty() && provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn sidebar_first_chat_opens_only_the_selected_picker_and_keeps_unsent_work() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.sidebar = true;
    host.state.composer.set_text("my unsent request");
    host.state.composer.move_left();
    let caret = host.state.composer.cursor();
    let id = host.session_id;
    let model = host.state.model_id.clone();
    let mode = host.state.mode;
    let auth = std::fs::read(&fixture.paths.auth_file).unwrap();
    let intro = draw(&mut host);
    for label in [
        "Getting started",
        "/model   Choose a model",
        "/agent   Choose an agent",
        "Ctrl+A in Models opens Connect.",
        "View tasks",
        "View server status",
    ] {
        assert!(intro.contains(label), "{label}: {intro}");
    }
    for model_menu in [true, false] {
        let label = if model_menu {
            "/model   Choose"
        } else {
            "/agent   Choose"
        };
        click(&mut host, label).await;
        if model_menu {
            assert!(matches!(host.state.overlay, Overlay::Model { .. }));
        } else {
            assert!(matches!(host.state.overlay, Overlay::Agent { .. }));
        }
        assert!(!draw(&mut host).contains("Getting started"));
        press(&mut host, KeyCode::Esc).await;
        assert!(draw(&mut host).contains("Getting started"));
        assert_eq!(host.state.composer.text(), "my unsent request");
        assert_eq!(host.state.composer.cursor(), caret);
        assert_eq!(host.state.model_id, model);
        assert_eq!(host.state.mode, mode);
        assert_eq!(host.session_id, id);
        assert!(host.active_job.is_none());
    }
    assert_eq!(std::fs::read(&fixture.paths.auth_file).unwrap(), auth);
    assert!(host
        .runtime
        .repository
        .load_messages(id)
        .unwrap()
        .is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn first_chat_setup_needs_a_full_panel_and_a_current_idle_owner() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for case in [
        "worker", "busy", "reply", "epoch", "resize", "drag", "focus", "hidden", "mini", "mode",
        "model", "moved",
    ] {
        let mut host = test_host(&fixture).await;
        host.state.view.sidebar = true;
        let target = locate(&mut host, "/agent   Choose");
        let model = locate(&mut host, "/model   Choose");
        mouse(&mut host, target, MouseEventKind::Down(MouseButton::Left)).await;
        match case {
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "busy" => host.state.busy = true,
            "reply" => host.state.push_notice(NoticeKind::Info, "A new message"),
            "epoch" => host.state.transcript_epoch += 1,
            "resize" => {
                host.handle_terminal_event(Event::Resize(90, 19)).await;
            }
            "drag" => mouse(&mut host, model, MouseEventKind::Drag(MouseButton::Left)).await,
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "hidden" => host.state.view.sidebar = false,
            "mini" => host.state.mini_replay = Some(5),
            "mode" => host.state.mode = opencode_core::AgentMode::Plan,
            "model" => host.state.model_id = "changed".into(),
            "moved" => {}
            _ => unreachable!(),
        }
        mouse(
            &mut host,
            if case == "moved" { model } else { target },
            MouseEventKind::Up(MouseButton::Left),
        )
        .await;
        assert!(host.state.overlay.is_none(), "{case}");
        if matches!(
            case,
            "worker" | "busy" | "reply" | "hidden" | "mini" | "focus"
        ) {
            assert!(!draw(&mut host).contains("Getting started"), "{case}");
        }
    }
    let mut host = test_host(&fixture).await;
    host.state.view.sidebar = true;
    for height in 16..36 {
        let frame = fork_picker::draw(&mut host, 142, height);
        let shown = frame.contains("Getting started");
        for label in [
            "/agent   Choose",
            "/model   Choose",
            "Ctrl+A in Models opens Connect.",
        ] {
            assert_eq!(frame.contains(label), shown, "{height}: {frame}");
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
