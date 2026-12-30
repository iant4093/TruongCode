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
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[path = "workers_history.rs"]
mod history;
