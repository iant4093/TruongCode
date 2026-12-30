use super::*;
use crossterm::event::KeyEventKind;
use opencode_core::permission::{PermissionAction, PermissionRequest};

fn roster(provider: &MockAnthropic) -> TuiFixture {
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_project_agent("coach","---\ndescription: Release guide\nmode: primary\nmodel: test-cheap\ntools: read, glob\n---\nPRIVATE_COACH_BODY");
    fixture.write_project_agent(
        "worker",
        "---\ndescription: HIDDEN_WORKER\nmode: subagent\n---\nPRIVATE_WORKER_BODY",
    );
    fixture
}

async fn press(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

fn unchanged(host: &Host) {
    assert_eq!(host.active_agent, None);
    assert_eq!(host.state.active_agent, None);
    assert_eq!(
        host.runtime
            .repository
            .get_session_agent(host.session_id)
            .unwrap(),
        None
    );
    assert!(host.state.composer.history().is_empty());
    assert_eq!(host.state.composer.text(), "my existing draft");
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
}

async fn new_chat(host: &mut Host) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('n'),
        KeyModifiers::CONTROL,
    )))
    .await;
}

#[tokio::test]
async fn agent_picker_new_chat_keeps_the_source_draft_and_persists_the_visible_primary() {
    use crate::tui::state::TabAction;
    for mini in [false, true] {
        let provider = MockAnthropic::start().await;
        let fixture = roster(&provider);
        let mut options = fixture.options();
        options.mini_replay = mini.then_some(20);
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let mut host = Host::new(runtime, options).unwrap();
        let original = host.session_id;
        let db = host.runtime.repository.clone();
        host.state.composer.set_text("my existing draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        host.state.open_agents();
        press(&mut host, KeyCode::Down).await;
        let shown = fork_picker::draw(&mut host, 106, 24);
        assert!(shown.contains("Release guide"));
        new_chat(&mut host).await;
        let id = host.session_id;
        assert_ne!(id, original);
        assert!(shown.contains("Ctrl+N new chat here"), "{shown}");
        assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
        assert_eq!(host.active_agent.as_deref(), Some("coach"));
        assert_eq!(host.state.active_agent, host.active_agent);
        assert_eq!(host.runner.config().model.id, "test-cheap");
        assert_eq!(db.get_session_agent(id).unwrap(), host.active_agent);
        assert_eq!(db.get_session_agent(original).unwrap(), None);
        assert_eq!(db.get_session(id).unwrap().unwrap().model_id, "test-model");
        assert!(db.load_messages(id).unwrap().is_empty());
        assert!(host.active_job.is_none() && provider.turn_requests().is_empty());

        // A queued second press must not fall through to ordinary Ctrl+N.
        new_chat(&mut host).await;
        assert_eq!(db.list_sessions().unwrap().len(), 2);
        assert_eq!(host.session_id, id);
        fork_picker::draw(&mut host, 106, 24);
        host.tab_action(id, TabAction::Select(original)).await;
        assert_eq!(host.session_id, original);
        unchanged(&host);
        assert_eq!(host.state.composer.cursor(), cursor);
        host.tab_action(original, TabAction::Select(id)).await;
        assert_eq!(host.session_id, id);
        assert_eq!(host.active_agent.as_deref(), Some("coach"));
        assert!(host.state.composer.is_empty());
        assert!(provider.turn_requests().is_empty());
        provider.queue(text_sse("COACH_READY"));
        submit_draft(&mut host, "a separate new turn").await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        let wire = provider.turn_requests();
        assert_eq!(wire.len(), 1);
        let request = request_json(&wire[0]);
        assert_eq!(request_model(&request), "test-cheap");
        assert_eq!(tool_names(&request), ["glob", "read"]);
        assert!(system_text(&request).contains("PRIVATE_COACH_BODY"));
        assert!(!wire[0].contains("my existing draft"));
        provider.shutdown();
    }
}

#[tokio::test]
async fn agent_picker_new_chat_honors_the_highlighted_policy_from_the_first_turn() {
    let provider = MockAnthropic::start().await;
    let fixture = roster(&provider);
    fixture.write_global_config("[permissions]\nread = \"allow\"\nedit = \"allow\"\n");
    fixture.write_workspace_file("greeting.txt", "hello\n");
    fixture.write_project_agent(
        "coach",
        "---\ndescription: Release guide\nmode: primary\nmodel: test-cheap\ntools: read, edit\npermission:\n  edit: deny\n---\nCOACH PROMPT BODY\n",
    );
    let mut host = test_host(&fixture).await;
    let db = host.runtime.repository.clone();
    let source = host.session_id;
    submit_draft(&mut host, "/agent coach").await;
    host.state.open_agents();
    assert!(fork_picker::draw(&mut host, 99, 24).contains("Ctrl+N new chat here"));
    new_chat(&mut host).await;
    let coach = host.session_id;
    assert_ne!(coach, source);
    assert_eq!(
        db.get_session_agent(source).unwrap().as_deref(),
        Some("coach")
    );
    assert_eq!(
        db.get_session_agent(coach).unwrap().as_deref(),
        Some("coach")
    );
    assert!(provider.turn_requests().is_empty());
    fork_picker::draw(&mut host, 99, 24);
    provider.queue(tool_use_sse(
        "toolu_new_chat_edit",
        "edit",
        &json!({"path": "greeting.txt", "old_string": "hello", "new_string": "changed"}),
    ));
    provider.queue(text_sse("EDIT_BLOCKED"));
    submit_draft(&mut host, "please edit the greeting").await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert!(host.state.pending_permission.is_none());
    let wire = provider.turn_requests();
    assert_eq!(wire.len(), 2);
    let first = request_json(&wire[0]);
    assert_eq!(request_model(&first), "test-cheap");
    assert_eq!(tool_names(&first), ["edit", "read"]);
    assert!(system_text(&first).contains("COACH PROMPT BODY"));
    assert!(request_json(&wire[1])
        .to_string()
        .contains("permission denied"));
    assert_eq!(fixture.read_workspace_file("greeting.txt"), "hello\n");

    host.state.open_agents();
    press(&mut host, KeyCode::Home).await;
    assert!(fork_picker::draw(&mut host, 99, 24).contains("Ctrl+N new chat here"));
    new_chat(&mut host).await;
    assert_ne!(host.session_id, coach);
    assert_eq!(host.active_agent, None);
    assert_eq!(host.runner.config().model.id, "test-model");
    assert_eq!(db.get_session_agent(host.session_id).unwrap(), None);
    assert_eq!(
        db.get_session_agent(coach).unwrap().as_deref(),
        Some("coach")
    );
    assert!(db.load_messages(host.session_id).unwrap().is_empty());
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn agent_picker_new_chat_requires_a_live_visible_route_and_physical_key() {
    let provider = MockAnthropic::start().await;
    for case in [
        "unpainted",
        "repeat",
        "release",
        "resize",
        "focus",
        "paste",
        "changed-row",
        "narrow",
        "worker-only",
        "worker-source",
        "permission",
        "editor",
        "clipboard",
        "busy",
        "archived",
        "owner",
        "workspace",
        "auto",
        "auto-late",
        "profile",
        "policy",
        "model",
        "catalog",
    ] {
        let fixture = roster(&provider);
        if case == "model" {
            fixture.write_project_agent(
                "coach",
                "---\ndescription: Release guide\nmode: primary\nmodel: unavailable\n---\nPRIVATE_COACH_BODY",
            );
        }
        let mut options = fixture.options();
        options.auto_approve = case == "auto";
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let mut host = Host::new(runtime, options).unwrap();
        let original = host.session_id;
        host.state.composer.set_text("my existing draft");
        if case == "clipboard" {
            host.start_clipboard(original, false, |_| std::future::pending());
            assert!(host.active_clipboard.is_some());
        }
        host.state.open_agents();
        host_key_plain(&mut host, KeyCode::Down).await;
        if case != "unpainted" {
            let width = if case == "narrow" { 32 } else { 100 };
            let frame = fork_picker::draw(&mut host, width, 26);
            assert!(frame.contains("coach"), "{case}: {frame}");
            assert_eq!(
                frame.contains("Ctrl+N new chat here"),
                !matches!(case, "narrow" | "auto"),
                "{case}"
            );
        }
        let mut key = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL);
        match case {
            "repeat" => key.kind = KeyEventKind::Repeat,
            "release" => key.kind = KeyEventKind::Release,
            "resize" => {
                host.handle_terminal_event(Event::Resize(100, 24)).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("build".into()))
                    .await;
            }
            "changed-row" => host.state.agents.swap(0, 1),
            "worker-only" => {
                host.handle_terminal_event(Event::Paste("HIDDEN_WORKER".into()))
                    .await;
                assert!(fork_picker::draw(&mut host, 100, 25).contains("No matching primary"));
            }
            "worker-source" => host.state.worker_parent = Some(Uuid::new_v4()),
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: original,
                action: PermissionAction::Read,
                target: "pending".into(),
                description: None,
            }),
            "editor" => host.terminal_action = Some(TerminalAction::Editor { slash: false }),
            "busy" => host.state.busy = true,
            "archived" => host
                .runtime
                .repository
                .set_session_archived(original, true)
                .unwrap(),
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "workspace" => host.state.workspace_root = fixture.workspace.join("moved"),
            "auto-late" => host.options.auto_approve = true,
            "profile" => fixture.write_project_agent(
                "coach",
                concat!(
                    "---\ndescription: Release guide\nmode: primary\n",
                    "model: test-cheap\ntools: read, glob\n---\nCHANGED_BODY"
                ),
            ),
            "catalog" => {
                let file = fixture.paths.model_catalog.as_ref().unwrap();
                let catalog = std::fs::read_to_string(file).unwrap();
                let changed = catalog.replace(
                    provider.base_url.trim_end_matches('/'),
                    "http://127.0.0.1:1",
                );
                assert_ne!(changed, catalog);
                std::fs::write(file, changed).unwrap();
            }
            "policy" => fixture.write_global_config("[permissions]\nread = \"deny\"\n"),
            _ => {}
        }
        host.handle_terminal_event(Event::Key(key)).await;
        if case == "clipboard" {
            assert!(host.active_clipboard.is_none());
            new_chat(&mut host).await;
        }
        assert_eq!(host.session_id, original, "{case}");
        assert_eq!(
            host.runtime.repository.list_sessions().unwrap().len(),
            1,
            "{case}"
        );
        unchanged(&host);
        if case == "permission" {
            assert!(host
                .state
                .pending_permission
                .as_ref()
                .unwrap()
                .answered
                .is_none());
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn agent_picker_selects_only_a_fresh_complete_and_visible_identity() {
    let provider = MockAnthropic::start().await;
    let fixture = roster(&provider);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("my existing draft");
    host.state.open_agents();
    let start = fork_picker::draw(&mut host, 100, 25);
    for shown in [
        "Search agents",
        "coach",
        "Default coding agent",
        "Release guide",
        "tools: Only: read, glob",
        "model: test-cheap",
    ] {
        assert!(start.contains(shown), "{shown} {start}");
    }
    for private in ["HIDDEN_WORKER", "PRIVATE_COACH_BODY", "PRIVATE_WORKER_BODY"] {
        assert!(!start.contains(private));
    }
    host.handle_terminal_event(Event::Paste("RLS GDE glob cheap".into()))
        .await;
    press(&mut host, KeyCode::Enter).await;
    unchanged(&host);
    assert!(fork_picker::draw(&mut host, 22, 5).contains("Enlarge"));
    press(&mut host, KeyCode::Tab).await;
    unchanged(&host);
    let matches = fork_picker::draw(&mut host, 104, 25);
    assert!(
        matches.contains("coach") && !matches.contains("Default coding agent"),
        "{matches}"
    );
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )))
    .await;
    unchanged(&host);
    host.handle_terminal_event(Event::Resize(80, 25)).await;
    press(&mut host, KeyCode::Enter).await;
    unchanged(&host);
    assert!(fork_picker::draw(&mut host, 80, 25).contains("Release guide"));
    press(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.active_agent.as_deref(), Some("coach"));
    assert_eq!(host.active_agent.as_deref(), Some("coach"));
    assert_eq!(
        host.runtime
            .repository
            .get_session_agent(host.session_id)
            .unwrap()
            .as_deref(),
        Some("coach")
    );
    assert_eq!(host.state.composer.text(), "my existing draft");
    assert!(host.state.composer.history().is_empty());
    host.state.open_agents();
    assert!(matches!(host.state.overlay, Overlay::Agent { selected: 1 }));
    let restored = fork_picker::draw(&mut host, 92, 21);
    assert!(restored.contains("Search agents") && restored.contains("agent · current coach"));
    press(&mut host, KeyCode::Esc).await;
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn agent_picker_does_not_reuse_a_stale_choice_or_untrusted_paste() {
    let provider = MockAnthropic::start().await;
    let fixture = roster(&provider);
    for case in [
        "reload",
        "mutate",
        "focus",
        "owner",
        "permission",
        "multiline",
        "oversize",
        "private",
        "worker",
        "empty",
        "narrow",
        "busy",
    ] {
        let mut host = test_host(&fixture).await;
        host.state.composer.set_text("my existing draft");
        host.state.open_agents();
        press(&mut host, KeyCode::Down).await;
        assert!(fork_picker::draw(&mut host, 90, 23).contains("coach"));
        match case {
            "reload" => host.state.set_agents(host.state.agents.clone()),
            "mutate" => host.state.agents.swap(0, 1),
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "permission" => {
                host.state.present_permission(PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: host.session_id,
                    action: PermissionAction::Read,
                    target: "request.txt".into(),
                    description: None,
                });
                assert!(host
                    .state
                    .handle_key(
                        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
                        Instant::now()
                    )
                    .is_empty());
                assert!(host
                    .state
                    .pending_permission
                    .as_ref()
                    .unwrap()
                    .answered
                    .is_none());
                let screen = fork_picker::draw(&mut host, 90, 23);
                assert!(
                    screen.to_lowercase().contains("permission required")
                        && !screen.contains("Release guide")
                );
                host.state.pending_permission = None;
            }
            "narrow" => {
                host.state.agents[1].id = "agent".repeat(12);
                host.state.open_agents();
                press(&mut host, KeyCode::Down).await;
                assert!(fork_picker::draw(&mut host, 36, 13).contains("Widen"));
            }
            "busy" => host.state.busy = true,
            _ => {
                let text = match case {
                    "multiline" => "coach\n/agent coach".to_owned(),
                    "oversize" => "α".repeat(129),
                    "private" => "token=NEVER_SHOW_THIS".to_owned(),
                    "worker" => "HIDDEN_WORKER".to_owned(),
                    _ => "nobody".to_owned(),
                };
                host.handle_terminal_event(Event::Paste(text)).await;
                let screen = fork_picker::draw(&mut host, 100, 27);
                assert!(!screen.contains("NEVER_SHOW_THIS") && !screen.contains("/agent coach"));
                assert!(
                    screen.contains("No matching primary") || screen.contains("Use one line"),
                    "{case} {screen}"
                );
            }
        }
        press(&mut host, KeyCode::Enter).await;
        unchanged(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
fn profile_cell(host: &mut Host, label: &str) -> (u16, u16) {
    let buffer = super::slash_pointer::paint(host, 106, 24);
    for row in 0..24 {
        let line = (0..106)
            .map(|col| buffer[(col, row)].symbol())
            .collect::<String>();
        if let Some((left, _)) = line.split_once(label) {
            return (left.chars().count() as u16, row);
        }
    }
    panic!("missing {label} in {buffer:?}");
}

#[tokio::test]
async fn agent_pointer_selects_then_switches_the_reviewed_profile_without_sending_or_opening_a_chat(
) {
    use super::slash_pointer::click;
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = roster(&provider);
        let mut options = fixture.options();
        options.mini_replay = mini.then_some(20);
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let mut host = Host::new(runtime, options).unwrap();
        host.state.view.mouse_capture = true;
        host.state.composer.set_text("my existing draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        let original = host.session_id;
        host.state.open_agents();
        let point = profile_cell(&mut host, "Release guide");
        click(&mut host, point).await;
        assert!(matches!(host.state.overlay, Overlay::Agent { selected: 1 }));
        press(&mut host, KeyCode::Enter).await;
        press(&mut host, KeyCode::Tab).await;
        new_chat(&mut host).await;
        unchanged(&host);
        assert!(fork_picker::draw(&mut host, 106, 24).contains("Enter or click again to switch"));
        let selected = profile_cell(&mut host, "▸ coach");
        click(&mut host, selected).await;
        press(&mut host, KeyCode::Enter).await;
        assert_eq!(host.active_agent.as_deref(), Some("coach"));
        assert_eq!(host.runner.config().model.id, "test-cheap");
        assert_eq!(host.session_id, original);
        assert_eq!(
            host.runtime.repository.get_session_agent(original).unwrap(),
            host.active_agent
        );
        assert!(host.state.overlay.is_none() && !host.state.busy);
        assert_eq!(host.state.composer.text(), "my existing draft");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        assert!(host
            .runtime
            .repository
            .load_messages(original)
            .unwrap()
            .is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn agent_pointer_rechecks_owner_policy_route_and_the_complete_gesture() {
    use super::slash_pointer::{click, event, paint, DOWN, UP};
    use crossterm::event::{MouseButton, MouseEventKind};
    let provider = MockAnthropic::start().await;
    for change in [
        "release",
        "drag",
        "held",
        "new chat",
        "resize",
        "physical",
        "capture",
        "layout",
        "reopen",
        "owner",
        "workspace",
        "permission",
        "draft",
        "auto",
        "policy",
        "body",
        "host transition",
        "catalog",
        "selection",
        "paste",
        "busy",
    ] {
        let fixture = roster(&provider);
        let mut host = test_host(&fixture).await;
        let original = host.session_id;
        host.state.view.mouse_capture = true;
        host.state.composer.set_text("my existing draft");
        host.state.open_agents();
        let cell = profile_cell(&mut host, "Release guide");
        click(&mut host, cell).await;
        let cell = profile_cell(&mut host, "▸ coach");
        if change != "release" {
            host.handle_terminal_event(event(DOWN, cell)).await;
        }
        match change {
            "release" => {}
            "drag" => {
                host.handle_terminal_event(event(MouseEventKind::Drag(MouseButton::Left), cell))
                    .await;
            }
            "held" => press(&mut host, KeyCode::Enter).await,
            "new chat" => new_chat(&mut host).await,
            "resize" => {
                paint(&mut host, 80, 22);
                paint(&mut host, 106, 24);
            }
            "physical" => {
                let menu = host.state.agent_menu.as_deref_mut().unwrap();
                assert!(menu
                    .pointer
                    .screen_changed(ratatui::layout::Size::new(105, 24)));
            }
            "capture" => host.state.view.mouse_capture = false,
            "layout" => host.state.mini_replay = Some(10),
            "reopen" => {
                press(&mut host, KeyCode::Esc).await;
                host.state.open_agents();
                paint(&mut host, 106, 24);
            }
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "workspace" => host.state.workspace_root = fixture.workspace.join("other"),
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: original,
                action: PermissionAction::Read,
                target: "check.txt".into(),
                description: None,
            }),
            "draft" => host.state.composer.set_text("different draft"),
            "auto" => host.options.auto_approve = true,
            "policy" => fixture.write_global_config("[permissions]\nread = \"deny\"\n"),
            "body" => fixture.write_project_agent(
                "coach",
                concat!(
                    "---\ndescription: Release guide\nmode: primary\n",
                    "model: test-cheap\ntools: read, glob\n---\nUPDATED_POLICY"
                ),
            ),
            "catalog" => {
                let path = fixture.paths.model_catalog.as_ref().unwrap();
                let catalog = std::fs::read_to_string(path).unwrap();
                let changed = catalog.replace(
                    provider.base_url.trim_end_matches('/'),
                    "http://127.0.0.1:1",
                );
                assert_ne!(catalog, changed);
                std::fs::write(path, changed).unwrap();
            }
            "selection" => host.state.agents.swap(0, 1),
            "paste" => {
                host.handle_terminal_event(Event::Paste("coach\n/clear".into()))
                    .await;
            }
            "host transition" => host.active_job = Some(7),
            "busy" => host.state.busy = true,
            _ => unreachable!(),
        }
        host.handle_terminal_event(event(UP, cell)).await;
        assert_eq!(host.session_id, original, "{change}");
        assert_eq!(
            host.runtime.repository.list_sessions().unwrap().len(),
            1,
            "{change}"
        );
        if change == "draft" {
            assert_eq!(host.state.composer.text(), "different draft");
            assert!(host.active_agent.is_none());
        } else {
            unchanged(&host);
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn agent_pointer_ignores_hidden_or_truncated_profiles_and_wheels_only_over_the_list() {
    use super::slash_pointer::{click, event, paint};
    use crossterm::event::MouseEventKind;
    let provider = MockAnthropic::start().await;
    let fixture = roster(&provider);
    for field in ["model", "tools", "description", "narrow", "wheel"] {
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = true;
        host.state.composer.set_text("my existing draft");
        let protected = "token=DO_NOT_DISPLAY";
        match field {
            "model" => host.state.agents[1].model = protected.into(),
            "tools" => host.state.agents[1].tools = protected.into(),
            "description" => host.state.agents[1].description = protected.into(),
            _ => {}
        }
        host.state.open_agents();
        let point = profile_cell(&mut host, "coach");
        if field == "wheel" {
            host.handle_terminal_event(event(MouseEventKind::ScrollDown, (0, 0)))
                .await;
            assert!(matches!(host.state.overlay, Overlay::Agent { selected: 0 }));
            host.handle_terminal_event(event(MouseEventKind::ScrollDown, point))
                .await;
            assert!(matches!(host.state.overlay, Overlay::Agent { selected: 1 }));
            press(&mut host, KeyCode::Enter).await;
            paint(&mut host, 106, 24);
            click(&mut host, point).await;
            unchanged(&host);
            continue;
        }
        let (width, point) = if field == "narrow" {
            (34, (4, point.1))
        } else {
            (106, point)
        };
        for _ in 0..2 {
            let screen = fork_picker::draw(&mut host, width, 24);
            assert!(!screen.contains(protected) && screen.contains("coach"));
            if field != "narrow" {
                assert!(screen.contains("(hidden)"));
            }
            click(&mut host, point).await;
            assert!(
                matches!(host.state.overlay, Overlay::Agent { selected: 0 }),
                "{field}"
            );
        }
        unchanged(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn agent_search_heading_keeps_the_caret_and_clips_only_whole_clusters() {
    use super::slash_pointer::paint;
    let provider = MockAnthropic::start().await;
    let fixture = roster(&provider);
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(12);
        host.state.open_agents();
        let opening = paint(&mut host, 100, 26);
        let title = opening
            .content()
            .chunks(100)
            .find_map(|cells| {
                let line = cells.iter().map(|cell| cell.symbol()).collect::<String>();
                line.contains("agent · current build").then_some(line)
            })
            .unwrap();
        assert!(title.contains("▌Search agents"));
        let query = format!("HEAD{}TAIL", "👩‍💻界e\u{301}".repeat(18));
        host.handle_terminal_event(Event::Paste(query.clone()))
            .await;
        for width in 30..=107 {
            let screen = paint(&mut host, width, 26);
            let line = screen
                .content()
                .chunks(usize::from(width))
                .find(|cells| cells.iter().any(|cell| cell.symbol() == "▌"))
                .unwrap();
            let text = line.iter().map(|cell| cell.symbol()).collect::<String>();
            assert!(
                text.contains("TAIL▌") && text.contains('…') && !text.contains("HEAD"),
                "{width} {text}"
            );
            for cell in line {
                let glyph = cell.symbol();
                if glyph.contains(['👩', '💻']) {
                    assert_eq!(glyph, "👩‍💻");
                }
                if glyph.contains('\u{301}') {
                    assert_eq!(glyph, "e\u{301}");
                }
            }
        }
        assert_eq!(
            host.state.current_agent_menu().unwrap().query.as_str(),
            query
        );
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        host.handle_terminal_event(Event::Paste("token=NEVER_REVEAL".into()))
            .await;
        let invalid = fork_picker::draw(&mut host, 90, 23);
        assert!(invalid.contains("Use one line") && !invalid.contains("NEVER_REVEAL"));
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn agent_search_backspace_erases_entire_graphemes_in_both_layouts() {
    let provider = MockAnthropic::start().await;
    let fixture = roster(&provider);
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(12);
        host.state.composer.set_text("my existing draft");
        host.state.open_agents();
        host.handle_terminal_event(Event::Paste("co👩‍💻e\u{301}".into()))
            .await;
        for expected in ["co👩‍💻", "co", "c", ""] {
            press(&mut host, KeyCode::Backspace).await;
            assert_eq!(
                host.state.current_agent_menu().unwrap().query.as_str(),
                expected
            );
        }
        unchanged(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn agent_picker_pages_visible_profiles_and_keeps_policy_search_private() {
    let provider = MockAnthropic::start().await;
    let fixture = roster(&provider);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("my existing draft");
    for index in 0..11 {
        let mut row = host.state.agents[1].clone();
        row.id = format!("choice{index:02}");
        row.description = if index == 2 {
            "authorization=NEVER_SHOW_THIS".into()
        } else {
            format!("Édition 東京 {index}")
        };
        if index == 2 {
            row.tools = "api_key=NEVER_SHOW_THIS".into();
            row.model = "unsafe\u{202e}NEVER_SHOW_THIS".into();
        }
        host.state.agents.push(row);
    }
    host.state.open_agents();
    let narrow = fork_picker::draw(&mut host, 34, 9);
    assert!(narrow.contains("Search agents · ↑↓ Enter Esc"), "{narrow}");
    let screen = fork_picker::draw(&mut host, 95, 44);
    assert!(screen.contains("(hidden)") && !screen.contains("NEVER_SHOW_THIS"));
    host.handle_terminal_event(Event::Paste("task-guide".into()))
        .await;
    assert!(!host.state.current_agent_menu().unwrap().invalid);
    for ch in " tokenizer glob".chars() {
        host_key(&mut host, KeyCode::Char(ch), KeyModifiers::NONE).await;
    }
    assert_eq!(
        host.state.current_agent_menu().unwrap().query.as_str(),
        "task-guide tokenizer glob"
    );
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    for ch in "token=NEVER_SHOW_THIS".chars() {
        host_key(&mut host, KeyCode::Char(ch), KeyModifiers::NONE).await;
    }
    assert!(host.state.current_agent_menu().unwrap().invalid);
    assert!(host.state.current_agent_menu().unwrap().query.is_empty());
    assert!(!fork_picker::draw(&mut host, 95, 23).contains("NEVER_SHOW_THIS"));
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert!(!host.state.current_agent_menu().unwrap().invalid);
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    host.handle_terminal_event(Event::Paste("NEVER_SHOW_THIS".into()))
        .await;
    assert!(fork_picker::draw(&mut host, 95, 23).contains("No matching primary"));
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    host.handle_terminal_event(Event::Paste("ÉDITION 東京 glob".into()))
        .await;
    let screen = fork_picker::draw(&mut host, 87, 11);
    assert_eq!(host.state.current_agent_menu().unwrap().page, 3);
    assert!(
        screen.contains("choice00") && screen.contains("choice03") && !screen.contains("choice02")
    );
    press(&mut host, KeyCode::PageDown).await;
    assert!(matches!(host.state.overlay, Overlay::Agent { selected: 3 }));
    press(&mut host, KeyCode::End).await;
    assert!(matches!(host.state.overlay, Overlay::Agent { selected: 9 }));
    assert!(fork_picker::draw(&mut host, 87, 11).contains("choice10"));
    press(&mut host, KeyCode::PageUp).await;
    assert!(matches!(host.state.overlay, Overlay::Agent { selected: 6 }));
    press(&mut host, KeyCode::Home).await;
    assert!(matches!(host.state.overlay, Overlay::Agent { selected: 0 }));
    press(&mut host, KeyCode::Up).await;
    assert!(matches!(host.state.overlay, Overlay::Agent { selected: 9 }));
    press(&mut host, KeyCode::Esc).await;
    unchanged(&host);
    assert!(host.state.agent_menu.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
