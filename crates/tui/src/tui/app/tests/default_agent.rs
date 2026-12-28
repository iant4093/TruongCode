use super::*;

fn trusted_coach(provider: &MockAnthropic) -> TuiFixture {
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("default_agent = 'coach'\n");
    std::fs::create_dir_all(&fixture.paths.global_agents_dir).unwrap();
    std::fs::write(
        fixture.paths.global_agents_dir.join("coach.md"),
        "---\ndescription: My coach\nmode: primary\nmodel: test-cheap\ntools: read, glob\n---\nCOACH_CONFIGURED_GLOBALLY",
    ).unwrap();
    fixture
}

#[tokio::test]
async fn new_chat_applies_global_primary_without_rewriting_old_drafts_or_explicit_picks() {
    use crate::tui::state::TabAction;
    for mini in [false, true] {
        let provider = MockAnthropic::start().await;
        let fixture = trusted_coach(&provider);
        let mut options = fixture.options();
        options.mini_replay = mini.then_some(20);
        let runtime = Runtime::build(options.runtime_options()).await.unwrap();
        let mut host = Host::open(runtime, options, None, None).unwrap();
        let db = host.runtime.repository.clone();
        let first = host.session_id;
        host.state.composer.set_text("Keep my draft");
        let fresh = live_turns::new_tab(&mut host).await;
        assert_eq!(host.active_agent.as_deref(), Some("coach"));
        assert_eq!(host.state.active_agent, host.active_agent);
        assert_eq!(host.runner.config().model.id, "test-cheap");
        assert_eq!(db.get_session_agent(fresh).unwrap(), host.active_agent);
        assert_eq!(db.get_session_agent(first).unwrap(), None);
        assert_eq!(
            db.get_session(fresh).unwrap().unwrap().model_id,
            "test-model"
        );
        assert!(host.state.composer.is_empty());
        assert!(provider.turn_requests().is_empty());
        provider.queue(text_sse("Done"));
        submit_draft(&mut host, "One question").await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        let wire = provider.turn_requests();
        assert_eq!(wire.len(), 1);
        let body = request_json(&wire[0]);
        assert_eq!(request_model(&body), "test-cheap");
        assert_eq!(tool_names(&body), ["glob", "read"]);
        assert!(system_text(&body).contains("COACH_CONFIGURED_GLOBALLY"));
        assert!(!wire[0].contains("Keep my draft"));

        host.tab_action(fresh, TabAction::Select(first)).await;
        assert_eq!(host.session_id, first);
        assert_eq!(host.state.composer.text(), "Keep my draft");
        assert_eq!(host.active_agent, None);
        assert_eq!(host.runner.config().model.id, "test-model");
        // The picker explicitly starts a new Build chat even with a default.
        host.state.open_agents();
        let screen = fork_picker::draw(&mut host, 105, 22);
        assert!(screen.contains("Ctrl+N new chat here"), "{screen}");
        // The host intercepts this picker-only shortcut before the
        // ordinary composer key dispatcher.
        host.handle_terminal_event(Event::Key(KeyEvent::new(
            KeyCode::Char('n'),
            KeyModifiers::CONTROL,
        )))
        .await;
        let picked = host.session_id;
        assert_ne!(picked, first);
        assert_ne!(picked, fresh);
        assert_eq!(host.active_agent, None);
        assert_eq!(db.get_session_agent(picked).unwrap(), None);
        assert_eq!(
            db.get_session_agent(fresh).unwrap().as_deref(),
            Some("coach")
        );
        host.runtime.shutdown().await;
        provider.shutdown();
    }
}

#[tokio::test]
async fn default_agent_rechecks_the_owner_before_creating_a_tab_or_replacing_a_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = trusted_coach(&provider);
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    host.state.composer.set_text("old text");
    let tab = host.new_tab_host(None).unwrap();
    assert_eq!(tab.active_agent.as_deref(), Some("coach"));
    assert_eq!(tab.runner.config().model.id, "test-cheap");
    assert_eq!(host.active_agent, None);
    drop(tab);
    let db = host.runtime.repository.clone();
    let before = db.list_sessions().unwrap();
    fixture.write_project_agent("coach", "---\nmode: primary\n---\nUNTRUSTED_OVERRIDE");
    assert!(host.new_tab_host(None).is_err());
    host.new_session();
    assert_eq!(host.session_id, first);
    assert_eq!(host.state.composer.text(), "old text");
    assert_eq!(db.list_sessions().unwrap(), before);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn new_session_agent_failure_leaves_no_orphan_event_or_partial_chat() {
    let provider = MockAnthropic::start().await;
    let fixture = trusted_coach(&provider);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let path = crate::runtime::database_path(&fixture.paths);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_agent BEFORE INSERT ON session_agents
        BEGIN SELECT RAISE(ABORT, 'PRIVATE_FAILURE'); END;",
    )
    .unwrap();
    let mut events = host.runtime.events.subscribe();
    assert!(host
        .runtime
        .create_session_with_agent("Rejected", Some("coach"))
        .is_err());
    host.state.composer.set_text("draft");
    host.new_session();
    assert_eq!(host.session_id, id);
    assert_eq!(host.state.composer.text(), "draft");
    assert!(!rendered_screen(&host.state).contains("PRIVATE_FAILURE"));
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(
            event,
            opencode_core::AgentEvent::SessionCreated { .. }
        ));
    }
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn default_plan_uses_builtin_read_only_mode_even_in_a_new_plan_only_project() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let target = second_workspace(&fixture);
    fixture.write_global_config("default_agent = 'plan'\n");
    fixture.write_project_agent("plan", "---\nmode: primary\n---\nPRIVATE_SHADOW");
    std::fs::write(
        target.join("opencode.toml"),
        "default_agent = 'build'\n[agents.plan]\nmodel = 'test-cheap'\n",
    )
    .unwrap();
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    let live = host.new_tab_host(None).unwrap();
    assert_eq!(live.runner.mode(), AgentMode::Plan);
    assert_eq!(live.active_agent, None);
    drop(live);
    let id = live_turns::new_tab(&mut host).await;
    assert_eq!(host.active_agent, None);
    assert_eq!(host.state.mode, AgentMode::Plan);
    assert_eq!(host.runner.mode(), AgentMode::Plan);
    let db = host.runtime.repository.clone();
    assert_eq!(
        db.get_session(first).unwrap().unwrap().mode,
        AgentMode::Build
    );
    assert_eq!(db.get_session(id).unwrap().unwrap().mode, AgentMode::Plan);
    host.tab_action(id, crate::tui::state::TabAction::Select(first))
        .await;
    assert_eq!(host.state.mode, AgentMode::Build);
    submit_draft(&mut host, "/open ../second project").await;
    paint_workspace_selection(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.runtime.workspace_root, target);
    assert_eq!(host.state.mode, AgentMode::Plan);
    assert_eq!(host.runner.mode(), AgentMode::Plan);
    assert_eq!(host.runner.config().model.id, "test-cheap");
    assert_eq!(
        host.runtime.fresh_chat_profile(AgentMode::Explore).unwrap(),
        (AgentMode::Explore, None)
    );
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}
