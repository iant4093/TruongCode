use super::*;

#[tokio::test]
async fn inspect_worker_metadata_keeps_draft_files_and_never_opens_history() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file("data.pdf", "%PDF-1.7");
    let mut host = test_host(&fixture).await;
    let root = host.session_id;
    let other = saved_session(&host, "other branch", Some(root));
    saved_session(&host, "other assignment", Some(other.id));
    let owner = saved_session(&host, "HIDDEN_TITLE\u{1b}payload", Some(root));
    let first = saved_session(&host, "HIDDEN_CHILD", Some(owner.id));
    saved_session(&host, "HIDDEN_NESTED", Some(first.id));
    saved_session(&host, "HIDDEN_CHILD", Some(owner.id));
    let repo = host.runtime.repository.clone();
    repo.create_session(&NewSession::new("/not-this-project", "m").with_parent_id(owner.id))
        .unwrap();
    repo.append_message(&Message::new(
        owner.id,
        Role::Assistant,
        vec![
            MessagePart::text("HIDDEN_REPLY"),
            MessagePart::step_meta("private-model", 12, 4, 0, 0, 0.1234),
        ],
        1000,
    ))
    .unwrap();
    submit_draft(&mut host, "/attach data.pdf").await;
    type_into(&mut host.state, "draft");
    key(&mut host, KeyCode::Left).await;
    let caret = host.state.composer.cursor();
    palette(&mut host).await;
    assert!(screen(&mut host).contains("Tab  Details"));
    assert_eq!(panel(&host).row().unwrap().id, owner.id);
    key(&mut host, KeyCode::Tab).await;
    let view = fork_picker::draw(&mut host, 64, 14);
    for required in [
        "Worker details",
        &owner.id.to_string(),
        &root.to_string(),
        &crate::cli::format_utc_millis(owner.created_at),
        "$0.1234",
        "inactive",
        "Direct 2  Descendants 3  Running 0  Unknown 0",
        "Tab/Esc  Back",
    ] {
        assert!(view.contains(required), "{required:?} missing in {view}");
    }
    assert!(!view.contains("HIDDEN") && !view.contains("private-model"));
    key(&mut host, KeyCode::Enter).await;
    key(&mut host, KeyCode::Right).await;
    ctrl(&mut host, 'a').await;
    assert_eq!(panel(&host).details.as_ref().unwrap().id, owner.id);
    assert_eq!(host.session_id, root);
    key(&mut host, KeyCode::Tab).await;
    assert!(panel(&host).details.is_none());
    assert_eq!(panel(&host).row().unwrap().id, owner.id);
    key(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "draft");
    assert_eq!(host.state.composer.cursor(), caret);
    assert!(host.state.has_files() && provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn inspect_scrolls_all_parents_and_refuses_changed_ancestor_or_hidden_controls() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let root = host.session_id;
    let mut path = vec![root];
    for _ in 0..11 {
        path.push(saved_session(&host, "PRIVATE_TITLE", path.last().copied()).id);
    }
    let leaf = path.pop().unwrap();
    submit_draft(&mut host, "/workers").await;
    screen(&mut host);
    key(&mut host, KeyCode::PageDown).await;
    assert_eq!(panel(&host).row().unwrap().id, leaf);
    fork_picker::draw(&mut host, 63, 13);
    key(&mut host, KeyCode::Tab).await;
    assert!(panel(&host).details.is_none());
    screen(&mut host);
    key(&mut host, KeyCode::Tab).await;
    path.reverse();
    assert_eq!(panel(&host).details.as_ref().unwrap().parents, path);
    let mut shown = 0;
    while shown < path.len() {
        let view = fork_picker::draw(&mut host, 64, 14);
        let data = panel(&host).details.as_ref().unwrap();
        assert_eq!(data.id, leaf);
        assert!(view.contains(&leaf.to_string()));
        assert!(data.offset <= shown);
        for id in path.iter().skip(data.offset).take(panel(&host).page) {
            assert!(view.contains(&id.to_string()), "{id} not in {view}");
        }
        assert!(data.offset + panel(&host).page > shown);
        shown = data.offset + panel(&host).page;
        if shown < path.len() {
            key(&mut host, KeyCode::PageDown).await;
        }
    }
    let expanded = screen(&mut host);
    assert!(path.iter().all(|id| expanded.contains(&id.to_string())));
    assert_eq!(panel(&host).details.as_ref().unwrap().offset, 0);
    host.runtime
        .repository
        .update_session_mode(path[4], AgentMode::Plan)
        .unwrap();
    key(&mut host, KeyCode::F(5)).await;
    assert!(screen(&mut host).contains("Worker changed."));
    assert!(host.worker_review.is_none() && panel(&host).details.is_none());
    assert!(panel(&host).rows.is_empty());
    assert_eq!(host.session_id, root);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn worker_status_refreshes_on_registry_changes_without_trusting_child_turn_events() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let root = host.session_id;
    let child = saved_session(&host, "child task", Some(root));
    host.active_job = Some(32);
    host.subtask = Some(ActiveSubtask {
        child_session_id: child.id,
    });
    host.state.busy = true;
    submit_draft(&mut host, "/workers").await;
    screen(&mut host);
    key(&mut host, KeyCode::Enter).await;
    let view = screen(&mut host);
    assert!(view.contains("Worker details") && view.contains("running"));
    assert!(!view.contains("Ctrl+D"));
    let ticket = panel(&host).ticket;
    host.handle_agent_event(AgentEvent::TurnFinished {
        session_id: child.id,
        steps: 1,
        reason: TurnStopReason::Completed,
    });
    host.sync_workers();
    assert!(panel(&host).row().unwrap().active);
    assert_eq!(panel(&host).ticket, ticket);
    let nested = saved_session(&host, "SECRET_LABEL", Some(child.id));
    host.handle_agent_event(AgentEvent::SessionCreated {
        session_id: nested.id,
        parent_id: Some(child.id),
        mode: nested.mode,
        title: "SECRET_LABEL".into(),
        model_id: "SECRET_MODEL".into(),
        workspace_path: host.runtime.workspace_key.clone(),
        created_at: nested.created_at,
    });
    host.sync_workers();
    let ticket2 = panel(&host).ticket;
    assert_ne!(ticket, ticket2);
    let view = screen(&mut host);
    assert!(!view.contains("SECRET"));
    assert!(view.contains("Direct 1  Descendants 1  Running 0  Unknown 1"));
    host.sync_workers();
    assert_eq!(panel(&host).ticket, ticket2);
    key(&mut host, KeyCode::Esc).await;
    screen(&mut host);
    ctrl(&mut host, 'a').await;
    let recorded = screen(&mut host);
    assert!(recorded.contains("Recorded (1)") && recorded.contains("unknown"));
    assert_eq!(panel(&host).row().unwrap().id, nested.id);
    key(&mut host, KeyCode::Tab).await;
    assert!(screen(&mut host).contains("Nested activity unavailable"));
    key(&mut host, KeyCode::Esc).await;
    screen(&mut host);
    ctrl(&mut host, 'a').await;
    screen(&mut host);
    key(&mut host, KeyCode::Enter).await;
    saved_session(&host, "newer recorded sibling", Some(root));
    host.subtask = None;
    host.sync_workers();
    assert!(!panel(&host).row().unwrap().active);
    assert_eq!(panel(&host).row().unwrap().id, child.id);
    assert_eq!(panel(&host).details.as_ref().unwrap().id, child.id);
    assert!(screen(&mut host).contains("inactive"));
    assert_eq!(host.session_id, root);
    host.active_job = Some(33);
    host.sync_workers();
    assert!(panel(&host).details.is_none() && panel(&host).rows.is_empty());
    assert!(host.worker_review.is_none());
    assert!(!host.state.cancelling && provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn inspection_requires_a_current_selection_and_its_original_owner() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let root = host.session_id;
    saved_session(&host, "first", Some(root));
    let selected = saved_session(&host, "second", Some(root));
    submit_draft(&mut host, "/workers").await;
    screen(&mut host);
    let effects = host.state.handle_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        Instant::now(),
    );
    assert_eq!(effects.len(), 1);
    host.runtime.repository.delete_session(selected.id).unwrap();
    saved_session(&host, "replacement", Some(root));
    host.execute_effect(effects[0].clone()).await;
    assert!(screen(&mut host).contains("Worker changed."));
    assert!(panel(&host).details.is_none() && panel(&host).rows.is_empty());
    key(&mut host, KeyCode::F(5)).await;
    screen(&mut host);
    key(&mut host, KeyCode::Tab).await;
    assert!(screen(&mut host).contains("Worker details"));
    host.state.session_id = Some(Uuid::new_v4());
    host.sync_workers();
    assert!(panel(&host).details.is_none() && panel(&host).rows.is_empty());
    assert_eq!(host.session_id, root);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn live_nested_explore_is_counted_under_its_general_worker_without_stop_authority() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse(
            "launch",
            "subagent",
            &json!({"agent":"general","prompt":"investigate"}),
        ),
        tool_use_sse(
            "nested",
            "subagent",
            &json!({"agent":"explore","prompt":"lookup"}),
        ),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nsubagent=\"allow\"\n");
    let mut host = test_host(&fixture).await;
    let root = host.session_id;
    let cfg = host.runner.config();
    let blocked = Arc::new(Blocked::default());
    host.runner = AgentRunner::new(
        AgentRunnerConfig::new(
            root,
            cfg.provider.clone(),
            cfg.model.clone(),
            "",
            cfg.store.clone(),
        )
        .with_workspace(cfg.workspace_root.clone(), cfg.working_dir.clone())
        .with_events(cfg.events.clone())
        .with_permission_requester(cfg.permission_requester.clone())
        .with_general_subagent(SubagentConfig::new(cfg.provider.clone(), cfg.model.clone()))
        .with_subagent(SubagentConfig::new(blocked.clone(), cfg.model.clone())),
    )
    .with_subagent_depth(2);
    submit_draft(&mut host, "start nested workers").await;
    tokio::time::timeout(Duration::from_secs(5), blocked.0.notified())
        .await
        .unwrap();
    host.drain_events();
    palette(&mut host).await;
    assert!(screen(&mut host).contains("Active (2)"));
    let owner = panel(&host).row().unwrap().id;
    key(&mut host, KeyCode::Enter).await;
    assert!(screen(&mut host).contains("Direct 1  Descendants 1  Running 1  Unknown 0"));
    key(&mut host, KeyCode::Esc).await;
    key(&mut host, KeyCode::Down).await;
    screen(&mut host);
    let row = panel(&host).row().unwrap();
    assert_eq!(row.parent, Some(owner));
    assert_eq!(row.mode, AgentMode::Explore);
    assert!(host.runner.is_active_child(row.id) && row.active && !row.cancel);
    let helper = row.id;
    assert!(host.runner.is_active_child_of(root, owner));
    assert!(host.runner.is_active_child_of(owner, helper));
    assert!(!host.runner.is_active_child_of(root, helper));
    key(&mut host, KeyCode::Enter).await;
    let view = screen(&mut host);
    assert!(view.contains(&owner.to_string()) && view.contains(&root.to_string()));
    assert!(!view.contains("Ctrl+D"));
    ctrl(&mut host, 'd').await;
    ctrl(&mut host, 'y').await;
    assert!(!host.runner.is_cancelled() && panel(&host).confirm.is_none());
    host.runner.cancel();
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
    assert!(!host.runner.is_active_child_of(owner, helper));
    assert_eq!(host.session_id, root);
    provider.shutdown();
}

#[tokio::test]
async fn large_worker_tree_labels_partial_counts_and_never_invents_missing_activity() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let root = host.session_id;
    let branch = saved_session(&host, "parent", Some(root));
    for _ in 0..130 {
        saved_session(&host, "hidden", Some(branch.id));
    }
    submit_draft(&mut host, "/workers").await;
    let count = panel(&host).rows.len();
    assert!(panel(&host).truncated && count == 128);
    assert!(screen(&mut host).contains("limited"));
    key(&mut host, KeyCode::Tab).await;
    let view = fork_picker::draw(&mut host, 64, 14);
    assert!(view.contains("counts limited") && view.contains("Tab/Esc  Back"));
    assert!(view.contains("Direct 127  Descendants 127  Running 0  Unknown 0"));
    assert_eq!(panel(&host).details.as_ref().unwrap().parents, [root]);
    key(&mut host, KeyCode::Esc).await;
    let small = fork_picker::draw(&mut host, 64, 14);
    assert!(
        small.contains("Space Fold 127") && small.contains("limited"),
        "{small}"
    );
    key(&mut host, KeyCode::Char(' ')).await;
    let small = fork_picker::draw(&mut host, 64, 14);
    assert!(
        small.contains("127 hidden")
            && small.contains("Space Expand 127")
            && small.contains("limited")
            && small.matches("Workers").count() == 2
            && small.contains("Jobs"),
        "{small}"
    );
    assert_eq!(panel(&host).filtered().count(), 1);
    assert_eq!(panel(&host).row().unwrap().id, branch.id);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[path = "workers_history.rs"]
mod history;

mod pointer {
    use super::*;
    use crossterm::event::{
        MouseButton::Left,
        MouseEvent,
        MouseEventKind::{self, Down, Drag, ScrollDown, ScrollUp, Up},
    };
    use ratatui::{backend::TestBackend, Terminal};

    fn worker_at(host: &mut Host, id: Uuid, width: u16, height: u16) -> (u16, u16) {
        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        term.draw(|frame| render::draw_interactive(frame, &mut host.state))
            .unwrap();
        let b = term.backend().buffer();
        let prefix = &id.to_string()[..8];
        for y in 0..height {
            for x in 0..width - 9 {
                if prefix
                    .chars()
                    .enumerate()
                    .all(|(i, ch)| b[(x + i as u16, y)].symbol() == ch.to_string())
                    && b[(x + 8, y)].symbol() == " "
                {
                    return (x, y);
                }
            }
        }
        panic!("missing worker {id}")
    }

    fn mouse(kind: MouseEventKind, (column, row): (u16, u16)) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    async fn point(host: &mut Host, kind: MouseEventKind, pos: (u16, u16)) {
        host.handle_terminal_event(Event::Mouse(mouse(kind, pos)))
            .await;
    }

    async fn click(host: &mut Host, pos: (u16, u16)) {
        point(host, Down(Left), pos).await;
        point(host, Up(Left), pos).await;
    }

    #[tokio::test]
    async fn a_fold_never_transfers_a_pressed_or_reviewed_worker_click() {
        let provider = MockAnthropic::start().await;
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let root = host.session_id;
        let parent = saved_session(&host, "parent", Some(root)).id;
        saved_session(&host, "child", Some(parent));
        submit_draft(&mut host, "/workers").await;
        let pos = worker_at(&mut host, parent, 104, 26);
        point(&mut host, Down(Left), pos).await;
        key(&mut host, KeyCode::Char(' ')).await;
        point(&mut host, Up(Left), pos).await;
        assert_eq!(panel(&host).folded_count(), 0);
        assert!(!screen(&mut host).contains("Click again"));
        click(&mut host, pos).await;
        assert!(screen(&mut host).contains("Click again"));
        key(&mut host, KeyCode::Char(' ')).await;
        click(&mut host, pos).await;
        key(&mut host, KeyCode::Enter).await;
        let frame = screen(&mut host);
        assert!(
            frame.contains("1 hidden") && !frame.contains("Click again"),
            "{frame}"
        );
        assert_eq!(host.session_id, root);
        click(&mut host, pos).await;
        assert!(panel(&host).details.is_none() && screen(&mut host).contains("Click again"));
        click(&mut host, pos).await;
        assert_eq!(panel(&host).details.as_ref().unwrap().id, parent);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn worker_pointer_scrolls_inside_then_selects_and_inspects_only_painted_ids() {
        let provider = MockAnthropic::start().await;
        for mini in [None, Some(4)] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut options = fixture.options();
            options.mini_replay = mini;
            let runtime = Runtime::build(options.runtime_options()).await.unwrap();
            let mut host = Host::new(runtime, options).unwrap();
            let root = host.session_id;
            let mut parent = root;
            for _ in 0..11 {
                parent = saved_session(&host, "HIDDEN_IDENTITY", Some(parent)).id;
            }
            host.state.composer.set_text("draft stays here");
            palette(&mut host).await;
            let first = panel(&host).row().unwrap().id;
            let pos = worker_at(&mut host, first, 64, 14);
            point(&mut host, ScrollDown, (0, 0)).await;
            assert_eq!(panel(&host).selected, 0);
            for i in 1..=6 {
                let current = panel(&host).row().unwrap().id;
                worker_at(&mut host, current, 64, 14);
                point(&mut host, ScrollDown, pos).await;
                assert_eq!(panel(&host).selected, i);
            }
            let id = panel(&host).filtered().nth(5).unwrap().id;
            let pos = worker_at(&mut host, id, 64, 14);
            click(&mut host, pos).await;
            assert_eq!(panel(&host).row().unwrap().id, id);
            assert!(panel(&host).details.is_none() && panel(&host).confirm.is_none());
            // A buffered press before the new top row paints is inert.
            click(&mut host, pos).await;
            let selected = fork_picker::draw(&mut host, 64, 14);
            assert!(
                selected.contains(&format!("Selected  {id}")) && !selected.contains("Click again"),
                "{selected}"
            );
            let pos = worker_at(&mut host, id, 64, 14);
            click(&mut host, pos).await;
            let selected = fork_picker::draw(&mut host, 64, 14);
            assert!(
                selected.contains(&format!("Selected  {id}")) && selected.contains("Click again"),
                "{selected}"
            );
            click(&mut host, pos).await;
            let details = fork_picker::draw(&mut host, 64, 14);
            assert!(
                details.contains("Worker details")
                    && details.contains(&id.to_string())
                    && !details.contains("HIDDEN"),
                "{details}"
            );
            let view = panel(&host).details.as_ref().unwrap();
            assert!(view.history.is_none() && view.offset == 0);
            point(&mut host, ScrollDown, (0, 0)).await;
            assert_eq!(panel(&host).details.as_ref().unwrap().offset, 0);
            fork_picker::draw(&mut host, 64, 14);
            point(&mut host, ScrollDown, pos).await;
            assert_eq!(panel(&host).details.as_ref().unwrap().offset, 1);
            fork_picker::draw(&mut host, 64, 14);
            point(&mut host, ScrollUp, pos).await;
            assert_eq!(panel(&host).details.as_ref().unwrap().offset, 0);
            fork_picker::draw(&mut host, 64, 14);
            click(&mut host, pos).await;
            assert!(panel(&host).details.as_ref().unwrap().history.is_none());
            key(&mut host, KeyCode::Esc).await;
            key(&mut host, KeyCode::Esc).await;
            assert_eq!(host.session_id, root);
            assert_eq!(host.state.composer.text(), "draft stays here");
            host.runtime.shutdown().await;
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn worker_pointer_rejects_held_interrupted_hidden_replaced_and_stale_rows() {
        let provider = MockAnthropic::start().await;
        for case in [
            "down",
            "drag",
            "held",
            "resize",
            "small",
            "focus",
            "off",
            "owner",
            "pasted",
            "refresh",
            "epoch",
            "replacement",
            "sibling",
            "session",
            "filter",
            "layout",
            "selection",
            "missing",
            "screen",
            "consent",
        ] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&fixture).await;
            let root = host.session_id;
            let id = saved_session(&host, "PRIVATE_TITLE", Some(root)).id;
            saved_session(&host, "PRIVATE_TITLE", Some(id));
            submit_draft(&mut host, "/workers").await;
            let pos = worker_at(&mut host, id, 104, 26);
            click(&mut host, pos).await;
            assert!(screen(&mut host).contains("Click again"));
            if case != "missing" {
                point(&mut host, Down(Left), pos).await;
            }
            match case {
                "down" => point(&mut host, Down(Left), pos).await,
                "drag" => point(&mut host, Drag(Left), pos).await,
                "held" => key(&mut host, KeyCode::Enter).await,
                "resize" => {
                    host.handle_terminal_event(Event::Resize(98, 25)).await;
                }
                "screen" => {
                    if let Overlay::Workers(menu) = &mut host.state.overlay {
                        menu.check_terminal_screen(ratatui::layout::Size::new(87, 20));
                    }
                }
                "small" => {
                    assert!(fork_picker::draw(&mut host, 63, 13).contains("Enlarge"));
                    screen(&mut host);
                }
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                "off" => host.state.view.mouse_capture = false,
                "owner" => host.state.workspace_root.push("elsewhere"),
                "pasted" => {
                    host.handle_terminal_event(Event::Paste("untrusted".into()))
                        .await;
                }
                "refresh" => {
                    key(&mut host, KeyCode::F(5)).await;
                    screen(&mut host);
                }
                "epoch" => host.state.transcript_epoch += 1,
                "replacement" => {
                    host.runtime.repository.delete_session(id).unwrap();
                    saved_session(&host, "replacement", Some(root));
                }
                "sibling" => {
                    saved_session(&host, "new", Some(root));
                }
                "session" => host.state.session_id = Some(Uuid::new_v4()),
                "filter" => {
                    if let Overlay::Workers(menu) = &mut host.state.overlay {
                        menu.active = true;
                    }
                }
                "selection" => {
                    if let Overlay::Workers(menu) = &mut host.state.overlay {
                        menu.selected = 1;
                    }
                }
                "layout" => host.state.mini_replay = Some(2),
                "consent" => host
                    .state
                    .present_permission(opencode_core::PermissionRequest {
                        id: Uuid::new_v4(),
                        session_id: id,
                        action: opencode_core::PermissionAction::Read,
                        target: "owned.txt".into(),
                        description: None,
                    }),
                "missing" => {}
                _ => unreachable!(),
            }
            point(&mut host, Up(Left), pos).await;
            assert_eq!(host.session_id, root, "{case}");
            if let Overlay::Workers(menu) = &host.state.overlay {
                assert!(
                    menu.details.is_none() && menu.confirm.is_none() && menu.pending.is_none(),
                    "{case}"
                );
            }
            assert_eq!(
                host.state.pending_permission.is_some(),
                case == "consent",
                "{case}"
            );
            assert!(!host.state.cancelling && host.active_job.is_none());
            host.runtime.shutdown().await;
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn worker_pointer_resets_on_busy_filter_and_refresh_and_never_stops_a_child() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "launch",
                "subagent",
                &json!({"thread":"hidden-worker","prompt":"private-task","background":true}),
            ),
            tool_use_sse(
                "wait",
                "subagent",
                &json!({"thread":"hidden-worker","action":"wait"}),
            ),
            text_sse("resumed"),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nsubagent=\"allow\"\n");
        let mut host = test_host(&fixture).await;
        let root = host.session_id;
        let other = saved_session(&host, "old child", Some(root)).id;
        let cfg = host.runner.config();
        let held = Arc::new(Blocked::default());
        let runner = AgentRunner::new(
            AgentRunnerConfig::new(
                root,
                cfg.provider.clone(),
                cfg.model.clone(),
                "",
                cfg.store.clone(),
            )
            .with_workspace(cfg.workspace_root.clone(), cfg.working_dir.clone())
            .with_events(cfg.events.clone())
            .with_permission_requester(cfg.permission_requester.clone())
            .with_subagent(SubagentConfig::new(held.clone(), cfg.model.clone())),
        );
        host.runner = runner.clone();
        submit_draft(&mut host, "start child").await;
        tokio::time::timeout(Duration::from_secs(5), held.0.notified())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while host.state.tool_count() < 2 {
                host.drain_events();
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        palette(&mut host).await;
        assert!(host.state.busy && panel(&host).row().unwrap().cancel);
        let child = panel(&host).row().unwrap().id;
        let pos = worker_at(&mut host, child, 104, 26);
        click(&mut host, pos).await;
        assert!(screen(&mut host).contains("Click again"));
        ctrl(&mut host, 'a').await;
        let inactive = worker_at(&mut host, other, 104, 26);
        click(&mut host, inactive).await;
        assert!(panel(&host).details.is_none() && screen(&mut host).contains("Click again"));
        ctrl(&mut host, 'a').await;
        assert!(!screen(&mut host).contains("Click again"));
        click(&mut host, pos).await;
        assert!(screen(&mut host).contains("Click again"));
        key(&mut host, KeyCode::F(5)).await;
        assert!(!screen(&mut host).contains("Click again"));
        click(&mut host, pos).await;
        assert!(panel(&host).details.is_none() && screen(&mut host).contains("Click again"));
        click(&mut host, pos).await;
        assert_eq!(panel(&host).details.as_ref().unwrap().id, child);
        let view = screen(&mut host);
        assert!(
            view.contains("Worker details")
                && !view.contains("private-task")
                && !view.contains("hidden-worker"),
            "{view}"
        );
        assert!(panel(&host).confirm.is_none());
        ctrl(&mut host, 'd').await;
        assert!(screen(&mut host).contains("Stop this background worker?"));
        click(&mut host, pos).await;
        ctrl(&mut host, 'y').await;
        assert!(
            panel(&host).confirm.is_none()
                && panel(&host).details.as_ref().unwrap().history.is_none()
        );
        assert!(runner.is_active_child(child) && !runner.is_cancelled());
        assert_eq!(host.session_id, root);
        key(&mut host, KeyCode::Esc).await;
        key(&mut host, KeyCode::Esc).await;
        let cancel = runner.background_worker_cancel(child).unwrap();
        assert!(cancel());
        assert_eq!(
            next_turn(&mut host).await.final_text.as_deref(),
            Some("resumed")
        );
        provider.shutdown();
    }

    #[tokio::test]
    async fn worker_filter_rejects_old_clicks_and_requires_two_fresh_clicks_on_the_result() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let root = host.session_id;
        let first = saved_session(&host, "hidden parent", Some(root)).id;
        let second = saved_session(&host, "hidden child", Some(first)).id;
        submit_draft(&mut host, "/workers").await;
        let previous = worker_at(&mut host, first, 104, 26);
        click(&mut host, previous).await;
        assert!(screen(&mut host).contains("Click again"));
        key(&mut host, KeyCode::Char('/')).await;
        host.handle_terminal_event(Event::Paste(second.to_string()))
            .await;
        let pos = worker_at(&mut host, second, 104, 26);
        click(&mut host, pos).await;
        assert!(panel(&host).filtering() && panel(&host).details.is_none());
        assert!(!screen(&mut host).contains("Click again"));
        key(&mut host, KeyCode::Enter).await;
        click(&mut host, previous).await;
        assert!(panel(&host).details.is_none());
        let pos = worker_at(&mut host, second, 104, 26);
        click(&mut host, pos).await;
        assert!(screen(&mut host).contains("Click again"));
        click(&mut host, pos).await;
        assert_eq!(panel(&host).details.as_ref().unwrap().id, second);
        assert!(panel(&host).details.as_ref().unwrap().history.is_none());
        assert_eq!(host.session_id, root);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn worker_pointer_defers_to_the_reviewed_owner_at_effect_delivery() {
        let provider = MockAnthropic::start().await;
        for case in ["epoch", "selection", "replaced", "mode", "archive", "agent"] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut host = test_host(&fixture).await;
            let root = host.session_id;
            let id = saved_session(&host, "child", Some(root)).id;
            saved_session(&host, "next", Some(id));
            submit_draft(&mut host, "/workers").await;
            let pos = worker_at(&mut host, id, 104, 26);
            click(&mut host, pos).await;
            assert!(screen(&mut host).contains("Click again"));
            assert!(host.worker_mouse(mouse(Down(Left), pos), false).is_empty());
            let effects = host.worker_mouse(mouse(Up(Left), pos), false);
            assert!(matches!(&effects[..], [Effect::Workers(_)]));
            assert!(
                matches!(panel(&host).pending,Some((_,crate::tui::state::workers::Action::Inspect(target))) if target==id)
            );
            match case {
                "epoch" => host.state.transcript_epoch += 1,
                "selection" => {
                    if let Overlay::Workers(menu) = &mut host.state.overlay {
                        menu.selected = 1;
                    }
                }
                "replaced" => {
                    host.runtime.repository.delete_session(id).unwrap();
                }
                "archive" => {
                    host.runtime
                        .repository
                        .set_session_archived(root, true)
                        .unwrap();
                }
                "mode" => host.state.mode = AgentMode::Plan,
                "agent" => host.state.active_agent = Some("changed".into()),
                _ => unreachable!(),
            }
            host.execute_effect(effects[0].clone()).await;
            assert!(
                panel(&host).details.is_none() && panel(&host).rows.is_empty(),
                "{case}"
            );
            assert!(screen(&mut host).contains("Worker changed."), "{case}");
            assert_eq!(host.session_id, root);
            host.runtime.shutdown().await;
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }
}

mod filter {
    use super::*;

    fn explore(host: &Host, parent: Uuid) -> Uuid {
        host.runtime
            .repository
            .create_session(
                &NewSession::new(host.runtime.workspace_key.clone(), "test-model")
                    .with_parent_id(parent)
                    .with_mode(AgentMode::Explore)
                    .with_title("HIDDEN_FILTER_WORKER"),
            )
            .unwrap()
            .id
    }

    async fn begin(host: &mut Host, query: &str) {
        assert!(screen(host).contains("/  Filter"));
        key(host, KeyCode::Char('/')).await;
        assert!(panel(host).filtering());
        host.handle_terminal_event(Event::Paste(query.into())).await;
    }

    async fn apply(host: &mut Host) {
        let shown = screen(host);
        assert!(shown.contains("Enter  Apply filter"), "{shown}");
        key(host, KeyCode::Enter).await;
        assert!(!panel(host).filtering() && panel(host).details.is_none());
        assert!(panel(host).pending.is_none() && !panel(host).visible);
    }

    #[tokio::test]
    async fn worker_filter_matches_visible_fields_and_enter_only_applies_in_both_layouts() {
        let provider = MockAnthropic::start().await;
        for mini in [None, Some(3)] {
            let fixture = TuiFixture::new(&provider.base_url);
            let mut options = fixture.options();
            options.mini_replay = mini;
            let runtime = Runtime::build(options.runtime_options()).await.unwrap();
            let mut host = Host::new(runtime, options).unwrap();
            host.state.view.mouse_capture = false;
            let root = host.session_id;
            let parent = saved_session(&host, "PRIVATE_PARENT_ASSIGNMENT", Some(root));
            let leaf = explore(&host, parent.id);
            host.runtime
                .repository
                .append_message(&Message::new(
                    leaf,
                    Role::Assistant,
                    vec![
                        MessagePart::text("PRIVATE_WORKER_TEXT"),
                        MessagePart::step_meta("PRIVATE_ROUTE", 18, 3, 0, 0, 9.1234),
                    ],
                    1000,
                ))
                .unwrap();
            submit_draft(&mut host, "/workers").await;
            let query = format!("{} ExPlOrE iNaCtIvE", &parent.id.to_string()[..8]);
            begin(&mut host, &query).await;
            // No typeahead or physical Enter may open the first result.
            key(&mut host, KeyCode::Enter).await;
            assert!(panel(&host).filtering());
            let small = fork_picker::draw(&mut host, 64, 14);
            for field in [
                &query,
                &format!("Selected  {leaf}"),
                "Inactive (1 of 2)",
                "Enter  Apply filter",
            ] {
                assert!(small.contains(field), "{field:?} missing from {small}");
            }
            for hidden in [
                "PRIVATE_",
                "HIDDEN_",
                "Open read-only",
                "Review stop",
                "F2 Terminals",
            ] {
                assert!(!small.contains(hidden), "{small}");
            }
            apply(&mut host).await;
            key(&mut host, KeyCode::Enter).await;
            assert_eq!(host.session_id, root);
            assert_eq!(panel(&host).row().unwrap().id, leaf);
            assert!(!panel(&host).visible);
            let applied = screen(&mut host);
            assert!(applied.contains("/  Edit") && applied.contains(&query));
            let other = explore(&host, parent.id);
            key(&mut host, KeyCode::F(5)).await;
            assert_eq!(panel(&host).row().unwrap().id, leaf);
            assert_eq!(panel(&host).filtered().count(), 2);
            assert!(screen(&mut host).contains(&format!("Selected  {leaf}")));
            key(&mut host, KeyCode::Tab).await;
            assert_eq!(panel(&host).details.as_ref().unwrap().id, leaf);
            let details = screen(&mut host);
            assert!(details.contains(&parent.id.to_string()) && !details.contains("PRIVATE_"));
            key(&mut host, KeyCode::Esc).await;
            assert!(screen(&mut host).contains(&query));
            ctrl(&mut host, 'a').await;
            assert!(screen(&mut host).contains("No matching workers."));
            ctrl(&mut host, 'a').await;
            assert_eq!(panel(&host).filtered().count(), 2);
            screen(&mut host);
            key(&mut host, KeyCode::Esc).await;
            assert!(panel(&host).filter_text().is_none());
            assert_eq!(panel(&host).filtered().count(), 3);
            begin(&mut host, &other.to_string()).await;
            apply(&mut host).await;
            assert_eq!(panel(&host).row().unwrap().id, other);
            let plain = screen(&mut host);
            assert!(plain.contains(&format!("Selected  {other}")));
            key(&mut host, KeyCode::Enter).await;
            assert_eq!(host.session_id, other);
            assert_eq!(host.state.worker_parent, Some(parent.id));
            host.runtime.shutdown().await;
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn worker_filter_excludes_hidden_payloads_and_rejects_unsafe_edits_as_a_whole() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let root = host.session_id;
        let id = explore(&host, root);
        host.runtime
            .repository
            .append_message(&Message::new(
                id,
                Role::Assistant,
                vec![
                    MessagePart::text("PRIVATE_WORKER_TEXT"),
                    MessagePart::step_meta("PRIVATE_ROUTE", 18, 3, 0, 0, 9.1234),
                ],
                1000,
            ))
            .unwrap();
        host.state.composer.set_text("held 🧭 draft");
        palette(&mut host).await;
        begin(&mut host, "HERE").await;
        assert_eq!(panel(&host).row().unwrap().id, id);
        assert!(screen(&mut host).contains("$9.1234"));
        for term in [
            "hidden_filter",
            "private_worker",
            "PRIVATE_ROUTE",
            "9.1234",
            "/exit",
            "!command",
        ] {
            ctrl(&mut host, 'u').await;
            host.handle_terminal_event(Event::Paste(term.into())).await;
            assert_eq!(panel(&host).filter_text(), Some(term));
            assert!(screen(&mut host).contains("No matching workers."));
            assert!(panel(&host).row().is_none());
        }
        assert!(!format!("{:?}", panel(&host)).contains("!command"));
        ctrl(&mut host, 'u').await;
        host.handle_terminal_event(Event::Paste("heree\u{301}👩‍💻".into()))
            .await;
        key(&mut host, KeyCode::Backspace).await;
        assert_eq!(panel(&host).filter_text(), Some("heree\u{301}"));
        key(&mut host, KeyCode::Backspace).await;
        assert_eq!(panel(&host).filter_text(), Some("here"));
        assert_eq!(panel(&host).row().unwrap().id, id);
        for invalid in [
            "api_key=HIDDEN_PASTE",
            "x\nHIDDEN_PASTE",
            "\u{202e}HIDDEN_PASTE",
            "\u{1b}[31mHIDDEN_PASTE",
            &"中".repeat(24),
            &"x".repeat(513),
        ] {
            host.handle_terminal_event(Event::Paste(invalid.into()))
                .await;
            let rejected = screen(&mut host);
            assert!(
                rejected.contains("Filter rejected")
                    && !rejected.contains("HIDDEN_PASTE")
                    && !rejected.contains("Selected  "),
                "{rejected}"
            );
            key(&mut host, KeyCode::Enter).await;
            assert!(panel(&host).row().is_none() && panel(&host).filtering());
            key(&mut host, KeyCode::Backspace).await;
            key(&mut host, KeyCode::Char('e')).await;
            assert_eq!(panel(&host).row().unwrap().id, id);
        }
        key(&mut host, KeyCode::Esc).await;
        assert!(panel(&host).filter_text().is_none());
        assert_eq!(panel(&host).row().unwrap().id, id);
        screen(&mut host);
        key(&mut host, KeyCode::Esc).await;
        assert_eq!(host.session_id, root);
        assert_eq!(host.state.composer.text(), "held 🧭 draft");
        assert!(host.state.overlay.is_none() && !host.quitting);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn worker_filter_blocks_hidden_retargeted_and_remapped_actions_until_reviewed() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let root = host.session_id;
        let id = explore(&host, root);
        host.state.keymap = serde_json::from_str(
            r#"{"keybinds":{"composer.subagent.select":"f6","composer.subagent.interrupt":"f7"}}"#,
        )
        .unwrap();
        submit_draft(&mut host, "/workers").await;
        begin(&mut host, "exp").await;
        assert!(screen(&mut host).contains("Enter  Apply filter"));
        for attempt in [
            KeyCode::Tab,
            KeyCode::F(6),
            KeyCode::F(7),
            KeyCode::F(2),
            KeyCode::Right,
            KeyCode::Left,
            KeyCode::F(5),
        ] {
            key(&mut host, attempt).await;
            assert!(panel(&host).filtering() && panel(&host).details.is_none());
            assert!(panel(&host).confirm.is_none() && !host.state.terminals.private());
        }
        assert!(fork_picker::draw(&mut host, 63, 13).contains("Enlarge"));
        host.handle_terminal_event(Event::Paste("ignored".into()))
            .await;
        key(&mut host, KeyCode::Char('x')).await;
        key(&mut host, KeyCode::Enter).await;
        assert!(panel(&host).filtering());
        assert_eq!(panel(&host).filter_text(), Some("exp"));
        screen(&mut host);
        host.state.transcript_epoch += 1;
        key(&mut host, KeyCode::Enter).await;
        assert!(panel(&host).filtering());
        apply(&mut host).await;
        key(&mut host, KeyCode::F(6)).await;
        assert_eq!(host.session_id, root);
        screen(&mut host);
        host.state.transcript_epoch += 1;
        key(&mut host, KeyCode::F(6)).await;
        assert_eq!(host.session_id, root);
        let visible = screen(&mut host);
        assert!(
            visible.contains("F6  Open read-only when idle"),
            "{visible}"
        );
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(host.session_id, root);
        key(&mut host, KeyCode::F(6)).await;
        assert_eq!(host.session_id, id);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn worker_filter_drops_details_after_a_status_transition_without_retargeting() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let root = host.session_id;
        let child = explore(&host, root);
        host.active_job = Some(32);
        host.subtask = Some(ActiveSubtask {
            child_session_id: child,
        });
        host.state.busy = true;
        submit_draft(&mut host, "/workers").await;
        begin(&mut host, "running").await;
        apply(&mut host).await;
        screen(&mut host);
        key(&mut host, KeyCode::Tab).await;
        assert_eq!(panel(&host).details.as_ref().unwrap().id, child);
        let sibling = explore(&host, root);
        host.subtask = None;
        host.sync_workers();
        assert!(panel(&host).details.is_none() && panel(&host).row().is_none());
        assert_eq!(panel(&host).filter_text(), Some("running"));
        assert!(!panel(&host).visible && !panel(&host).active);
        key(&mut host, KeyCode::Tab).await;
        let empty = screen(&mut host);
        assert!(
            empty.contains("No matching workers.") && !empty.contains(&sibling.to_string()),
            "{empty}"
        );
        key(&mut host, KeyCode::Esc).await;
        key(&mut host, KeyCode::Enter).await;
        assert!(panel(&host).details.is_none());
        assert!(screen(&mut host).contains("Inactive (2)"));
        assert_eq!(host.session_id, root);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn worker_filter_cannot_stop_from_the_field_and_removes_a_confirmed_stop_from_running() {
        let provider = MockAnthropic::start_scripted(vec![
            tool_use_sse(
                "launch",
                "subagent",
                &json!({"thread":"hidden-worker","prompt":"private-task","background":true}),
            ),
            tool_use_sse(
                "wait",
                "subagent",
                &json!({"thread":"hidden-worker","action":"wait"}),
            ),
            text_sse("resumed"),
        ])
        .await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("[permissions]\nsubagent=\"allow\"\n");
        let mut host = test_host(&fixture).await;
        let root = host.session_id;
        let cfg = host.runner.config();
        let held = Arc::new(Blocked::default());
        let runner = AgentRunner::new(
            AgentRunnerConfig::new(
                root,
                cfg.provider.clone(),
                cfg.model.clone(),
                "",
                cfg.store.clone(),
            )
            .with_workspace(cfg.workspace_root.clone(), cfg.working_dir.clone())
            .with_events(cfg.events.clone())
            .with_permission_requester(cfg.permission_requester.clone())
            .with_subagent(SubagentConfig::new(held.clone(), cfg.model.clone())),
        );
        host.runner = runner.clone();
        submit_draft(&mut host, "start child").await;
        tokio::time::timeout(Duration::from_secs(5), held.0.notified())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while host.state.tool_count() < 2 {
                host.drain_events();
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        palette(&mut host).await;
        begin(&mut host, "running").await;
        let child = panel(&host).row().unwrap().id;
        screen(&mut host);
        ctrl(&mut host, 'd').await;
        ctrl(&mut host, 'y').await;
        assert!(panel(&host).confirm.is_none() && runner.is_active_child(child));
        apply(&mut host).await;
        ctrl(&mut host, 'd').await;
        assert!(panel(&host).confirm.is_none());
        let ready = screen(&mut host);
        assert!(
            ready.contains("Review stop") && ready.contains(&child.to_string()),
            "{ready}"
        );
        ctrl(&mut host, 'd').await;
        assert_eq!(panel(&host).confirm, Some(child));
        assert!(screen(&mut host).contains("Stop this background worker?"));
        ctrl(&mut host, 'y').await;
        assert!(panel(&host).details.is_none() && panel(&host).row().is_none());
        assert!(!panel(&host).visible && panel(&host).confirm.is_none());
        assert_eq!(panel(&host).filter_text(), Some("running"));
        assert!(screen(&mut host).contains("No matching workers."));
        key(&mut host, KeyCode::Esc).await;
        key(&mut host, KeyCode::Esc).await;
        assert_eq!(
            next_turn(&mut host).await.final_text.as_deref(),
            Some("resumed")
        );
        assert_eq!(host.session_id, root);
        provider.shutdown();
    }

    #[tokio::test]
    async fn worker_filter_does_not_take_input_from_a_pending_approval() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let root = host.session_id;
        explore(&host, root);
        submit_draft(&mut host, "/workers").await;
        begin(&mut host, "exp").await;
        screen(&mut host);
        let id = Uuid::new_v4();
        host.state
            .present_permission(opencode_core::PermissionRequest {
                id,
                session_id: root,
                action: opencode_core::PermissionAction::Read,
                target: "manual.txt".into(),
                description: None,
            });
        host.handle_terminal_event(Event::Paste("untrusted".into()))
            .await;
        key(&mut host, KeyCode::Char('/')).await;
        let pending = host.state.pending_permission.as_ref().unwrap();
        assert_eq!(pending.request.id, id);
        assert!(pending.answered.is_none());
        assert_eq!(host.session_id, root);
        assert!(host.state.composer.is_empty() && provider.turn_requests().is_empty());
        assert!(!screen(&mut host).contains("untrusted"));
        provider.shutdown();
    }
}

mod families {
    use super::*;
    use crossterm::event::KeyEventKind;

    async fn layout(fixture: &TuiFixture, mini: bool) -> Host {
        let mut options = fixture.options();
        options.mini_replay = mini.then_some(3);
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        Host::new(runtime, options).unwrap()
    }

    async fn pick(host: &mut Host, id: Uuid) {
        let index = panel(host).filtered().position(|row| row.id == id).unwrap();
        for _ in 0..panel(host).rows.len() {
            if panel(host).selected == index {
                break;
            }
            let down = panel(host).selected < index;
            key(host, if down { KeyCode::Down } else { KeyCode::Up }).await;
        }
        assert_eq!(panel(host).row().unwrap().id, id);
    }

    fn ids(host: &Host) -> Vec<Uuid> {
        panel(host).filtered().map(|row| row.id).collect()
    }

    #[tokio::test]
    async fn nested_folds_preserve_other_branches_and_reveal_only_the_selected_search_path() {
        let provider = MockAnthropic::start().await;
        for mini in [false, true] {
            let f = TuiFixture::new(&provider.base_url);
            let mut host = layout(&f, mini).await;
            host.state.view.mouse_capture = false;
            let root = host.session_id;
            let a = saved_session(&host, "HIDDEN_PARENT", Some(root)).id;
            let b = saved_session(&host, "HIDDEN_BRANCH", Some(a)).id;
            let leaf = saved_session(&host, "HIDDEN_LEAF", Some(b)).id;
            let sister = saved_session(&host, "HIDDEN_SIBLING", Some(a)).id;
            let other = saved_session(&host, "HIDDEN_OTHER", Some(root)).id;
            let other_leaf = saved_session(&host, "HIDDEN_OTHER_CHILD", Some(other)).id;
            host.state.composer.set_text("Keep this draft.");
            key(&mut host, KeyCode::Left).await;
            let caret = host.state.composer.cursor();
            palette(&mut host).await;
            let ticket = panel(&host).ticket;
            let all = ids(&host);
            assert_eq!(all.len(), 6);
            for id in [other, b] {
                pick(&mut host, id).await;
                let frame = fork_picker::draw(&mut host, 64, 14);
                assert!(frame.contains("Space Fold 1"), "{frame}");
                key(&mut host, KeyCode::Char(' ')).await;
                assert!(panel(&host).pending.is_none() && !panel(&host).visible);
                assert!(screen(&mut host).contains("Space Expand 1"));
            }
            assert_eq!(ids(&host).len(), 4);
            assert!(!ids(&host).contains(&leaf) && !ids(&host).contains(&other_leaf));
            assert!(ids(&host).contains(&sister));
            pick(&mut host, a).await;
            let frame = screen(&mut host);
            assert!(
                frame.contains("2 hidden") && frame.contains("Space Fold 2"),
                "{frame}"
            );
            key(&mut host, KeyCode::Char(' ')).await;
            key(&mut host, KeyCode::Enter).await;
            let frame = fork_picker::draw(&mut host, 64, 14);
            assert!(
                frame.contains("4 hidden") && frame.contains("Space Expand 2"),
                "{frame}"
            );
            assert!(frame.contains(&format!("Selected  {a}")) && !frame.contains("HIDDEN_"));
            assert_eq!(ids(&host).len(), 2);
            assert_eq!(panel(&host).ticket, ticket);
            key(&mut host, KeyCode::Char(' ')).await;
            assert!(ids(&host).contains(&b) && ids(&host).contains(&sister));
            assert!(!ids(&host).contains(&leaf));
            screen(&mut host);
            key(&mut host, KeyCode::Char(' ')).await;
            screen(&mut host);
            key(&mut host, KeyCode::Char('/')).await;
            key(&mut host, KeyCode::Char(' ')).await;
            assert_eq!(panel(&host).filter_text(), Some(" "));
            assert_eq!(ids(&host), all);
            key(&mut host, KeyCode::Esc).await;
            assert_eq!(panel(&host).row().unwrap().id, a);
            assert_eq!(panel(&host).folded_count(), 4);
            screen(&mut host);
            key(&mut host, KeyCode::Char('/')).await;
            host.handle_terminal_event(Event::Paste(leaf.to_string()))
                .await;
            let frame = screen(&mut host);
            assert!(!frame.contains("Space Fold") && !frame.contains(" hidden"));
            assert_eq!(ids(&host), vec![leaf]);
            key(&mut host, KeyCode::Enter).await;
            screen(&mut host);
            key(&mut host, KeyCode::Char(' ')).await;
            assert_eq!(ids(&host), vec![leaf]);
            key(&mut host, KeyCode::Esc).await;
            assert_eq!(panel(&host).row().unwrap().id, leaf);
            assert!(screen(&mut host).contains("1 hidden"));
            assert!(ids(&host).contains(&b) && !ids(&host).contains(&other_leaf));
            assert_eq!(panel(&host).ticket, ticket);
            key(&mut host, KeyCode::Esc).await;
            assert_eq!(host.session_id, root);
            assert_eq!(host.state.composer.text(), "Keep this draft.");
            assert_eq!(host.state.composer.cursor(), caret);
        }
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn busy_worker_folds_do_not_hide_another_status_or_authorize_stop() {
        let provider = MockAnthropic::start().await;
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let root = host.session_id;
        let running = saved_session(&host, "live", Some(root)).id;
        let parent = saved_session(&host, "other", Some(root)).id;
        let child = saved_session(&host, "nested", Some(parent)).id;
        host.active_job = Some(32);
        host.subtask = Some(ActiveSubtask {
            child_session_id: running,
        });
        host.state.busy = true;
        submit_draft(&mut host, "/workers").await;
        assert!(screen(&mut host).contains("Active (1)"));
        ctrl(&mut host, 'a').await;
        let frame = screen(&mut host);
        assert!(
            frame.contains("Recorded (2)") && frame.contains("Space Fold 1"),
            "{frame}"
        );
        key(&mut host, KeyCode::Char(' ')).await;
        ctrl(&mut host, 'd').await;
        ctrl(&mut host, 'y').await;
        let frame = screen(&mut host);
        assert!(
            frame.contains("1 hidden") && !frame.contains("Review stop"),
            "{frame}"
        );
        assert_eq!(ids(&host), vec![parent]);
        ctrl(&mut host, 'a').await;
        let frame = screen(&mut host);
        assert!(
            frame.contains("Active (1)")
                && !frame.contains(" hidden")
                && !frame.contains("Space Fold"),
            "{frame}"
        );
        assert_eq!(ids(&host), vec![running]);
        key(&mut host, KeyCode::Char(' ')).await;
        assert_eq!(ids(&host), vec![running]);
        assert_eq!(host.active_job, Some(32));
        assert!(panel(&host).confirm.is_none() && !host.state.cancelling);
        ctrl(&mut host, 'a').await;
        assert!(screen(&mut host).contains("1 hidden"));
        key(&mut host, KeyCode::Char(' ')).await;
        assert_eq!(ids(&host), vec![parent, child]);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn a_status_change_reveals_the_same_selected_worker_through_an_existing_fold() {
        let provider = MockAnthropic::start().await;
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let root = host.session_id;
        let a = saved_session(&host, "parent", Some(root)).id;
        let b = saved_session(&host, "nested", Some(a)).id;
        let c = saved_session(&host, "leaf", Some(b)).id;
        submit_draft(&mut host, "/workers").await;
        // Supply successive snapshots to the pure menu. The middle row
        // changes tabs while the top and bottom rows remain inactive.
        let mut rows = panel(&host).rows.clone();
        rows.iter_mut().find(|r| r.id == b).unwrap().active = true;
        let Overlay::Workers(menu) = &mut host.state.overlay else {
            panic!()
        };
        menu.update(rows.clone(), false);
        let local = |host: &mut Host, key| {
            assert!(host
                .state
                .handle_workers_key(KeyEvent::new(key, KeyModifiers::NONE))
                .is_empty())
        };
        assert_eq!(ids(&host), vec![a, c]);
        assert!(screen(&mut host).contains("Space Fold 1"));
        local(&mut host, KeyCode::Char(' '));
        assert_eq!(ids(&host), vec![a]);
        screen(&mut host);
        assert!(host
            .state
            .handle_workers_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL))
            .is_empty());
        assert_eq!(ids(&host), vec![b]);
        rows.iter_mut().find(|r| r.id == b).unwrap().active = false;
        let Overlay::Workers(menu) = &mut host.state.overlay else {
            panic!()
        };
        menu.update(rows, false);
        assert_eq!(menu.row().unwrap().id, b);
        assert!(!menu.active && menu.folded_count() == 0 && !menu.visible);
        assert_eq!(ids(&host), vec![a, b, c]);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }

    #[tokio::test]
    async fn only_a_complete_current_worker_row_can_fold_and_refresh_keeps_the_parent_identity() {
        let provider = MockAnthropic::start().await;
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let root = host.session_id;
        let a = saved_session(&host, "parent", Some(root)).id;
        let b = saved_session(&host, "child", Some(a)).id;
        submit_draft(&mut host, "/workers").await;
        for size in [(63, 20), (65, 13)] {
            fork_picker::draw(&mut host, size.0, size.1);
            key(&mut host, KeyCode::Char(' ')).await;
            assert_eq!(ids(&host), vec![a, b]);
        }
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            screen(&mut host);
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::Char(' '),
                KeyModifiers::NONE,
                kind,
            )))
            .await;
            assert_eq!(ids(&host), vec![a, b]);
        }
        for cause in [
            "row", "selected", "size", "owner", "focus", "title", "clipped",
        ] {
            screen(&mut host);
            match cause {
                "size" => {
                    host.handle_terminal_event(Event::Resize(81, 19)).await;
                }
                "focus" => {
                    host.handle_terminal_event(Event::FocusLost).await;
                }
                "owner" => {
                    host.state.transcript_epoch += 1;
                }
                _ => {
                    let Overlay::Workers(menu) = &mut host.state.overlay else {
                        panic!()
                    };
                    match cause {
                        "selected" => menu.selected = 1,
                        "row" => menu.rows[0].cost = Some("changed".into()),
                        "title" => menu.pointer.frame.as_deref_mut().unwrap().branch = None,
                        _ => {
                            menu.rows[0].cost = Some("x".repeat(100));
                            fork_picker::draw(&mut host, 64, 14);
                        }
                    }
                }
            }
            key(&mut host, KeyCode::Char(' ')).await;
            assert_eq!(ids(&host), vec![a, b], "{cause}");
            if cause == "focus" {
                host.handle_terminal_event(Event::FocusGained).await;
            }
            let Overlay::Workers(menu) = &mut host.state.overlay else {
                panic!()
            };
            menu.rows[0].cost = None;
            menu.selected = 0;
        }
        screen(&mut host);
        key(&mut host, KeyCode::Char(' ')).await;
        assert_eq!(ids(&host), vec![a]);
        let old = panel(&host).ticket;
        let sibling = saved_session(&host, "new sibling", Some(root)).id;
        saved_session(&host, "new child", Some(a));
        let frame = screen(&mut host);
        assert!(frame.contains("1 hidden"), "{frame}");
        key(&mut host, KeyCode::F(5)).await;
        assert_ne!(panel(&host).ticket, old);
        assert_eq!(panel(&host).row().unwrap().id, a);
        assert_eq!(ids(&host).len(), 2);
        assert!(ids(&host).contains(&sibling));
        assert!(screen(&mut host).contains("2 hidden"));
        key(&mut host, KeyCode::Tab).await;
        let frame = screen(&mut host);
        assert!(frame.contains("Direct 2  Descendants 2") && !frame.contains("Space Expand"));
        key(&mut host, KeyCode::Char(' ')).await;
        assert_eq!(panel(&host).details.as_ref().unwrap().id, a);
        assert_eq!(panel(&host).folded_count(), 2);
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }
}
