use super::*;

fn configure(fixture: &WorkspaceFixture, name: &str) {
    let paths = &fixture.paths;
    std::fs::create_dir_all(&paths.global_agents_dir).unwrap();
    std::fs::write(&paths.global_config, format!("default_agent = '{name}'\n")).unwrap();
    std::fs::write(
        paths.global_agents_dir.join("coach.md"),
        format!("---\ndescription: My reviewer\nmode: primary\nmodel: {CHEAP_MODEL}\ntools: read\n---\nTRUSTED_REVIEWER\n"),
    ).unwrap();
}

#[tokio::test]
async fn bootstrap_and_first_send_use_the_trusted_primary_without_creating_an_extra_chat() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("ANSWER"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    configure(&fixture, "coach");
    let (app, sink) = start_runtime(&fixture).await;
    let snapshot = app.bootstrap().await.unwrap();
    assert_eq!(snapshot.default_agent.as_deref(), Some("coach"));
    assert_eq!(snapshot.agent, "coach");
    assert_eq!(snapshot.model_id, CHEAP_MODEL);
    assert_eq!(snapshot.base_model_id, TEST_MODEL);
    assert!(snapshot.session.is_none() && snapshot.sessions.is_empty());
    let pending = app.begin_new_thread().await.unwrap();
    assert_eq!(pending.agent, "coach");
    assert!(pending.sessions.is_empty());
    assert!(provider.requests().is_empty());
    let sent = app.send_prompt("Review this").await.unwrap();
    wait_for_turn_finished(&sink, sent.session_id, EVENT_TIMEOUT).await;
    let idle = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(idle.agent, "coach");
    assert_eq!(idle.sessions.len(), 1);
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 1);
    assert_eq!(request_model(&requests[0]), CHEAP_MODEL);
    assert!(request_system_text(&requests[0]).contains("TRUSTED_REVIEWER"));
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .unwrap();
    assert_eq!(
        repo.get_session_agent(sent.session_id).unwrap().as_deref(),
        Some("coach")
    );
    assert_eq!(
        repo.get_session(sent.session_id).unwrap().unwrap().model_id,
        TEST_MODEL
    );
    let picked = app.set_agent("build").await.unwrap();
    assert_eq!(picked.agent, "build");
    assert_eq!(picked.default_agent.as_deref(), Some("coach"));
    let new = app.new_session().await.unwrap();
    assert_eq!(new.agent, "coach");
    assert_eq!(new.model_id, CHEAP_MODEL);
    assert_eq!(
        repo.get_session_agent(new.session.id).unwrap().as_deref(),
        Some("coach")
    );
    let old = app
        .load_session(&sent.session_id.to_string())
        .await
        .unwrap();
    assert_eq!(old.agent, "build");
    assert_eq!(old.model_id, TEST_MODEL);
    assert_eq!(repo.get_session_agent(sent.session_id).unwrap(), None);
    assert_eq!(app.begin_new_thread().await.unwrap().agent, "coach");
    assert_eq!(repo.list_sessions().unwrap().len(), 2);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn plan_default_can_start_without_a_build_model_and_never_activates_plan_markdown() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    configure(&fixture, "plan");
    write_custom_agent(&fixture, "plan", "---\nmode: primary\n---\nSHADOW_PLAN");
    std::fs::write(
        &fixture.paths.project_config,
        format!("default_agent = 'build'\n[agents.plan]\nmodel = '{CHEAP_MODEL}'\n"),
    )
    .unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let initial = app.bootstrap().await.unwrap();
    assert_eq!(initial.mode, AgentMode::Plan);
    assert_eq!(initial.agent, "build");
    assert_eq!(initial.default_agent, None);
    assert_eq!(initial.model_id, CHEAP_MODEL);
    let session = app.new_session().await.unwrap();
    assert_eq!(session.agent, "build");
    assert_eq!(session.mode, AgentMode::Plan);
    let pending = app.begin_new_thread().await.unwrap();
    assert_eq!(pending.mode, AgentMode::Plan);
    assert!(pending.session.is_none());
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn a_project_shadow_never_replaces_a_trusted_default_in_an_idle_or_reopened_workspace() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    configure(&fixture, "coach");
    let (app, _) = start_runtime(&fixture).await;
    let first = app.new_session().await.unwrap();
    app.set_agent("build").await.unwrap();
    write_custom_agent(&fixture, "coach", "---\nmode: primary\n---\nPROJECT_SHADOW");
    assert!(app.begin_new_thread().await.is_err());
    assert!(app.new_session().await.is_err());
    let unchanged = app.bootstrap().await.unwrap();
    assert_eq!(unchanged.session.unwrap().id, first.session.id);
    assert_eq!(unchanged.agent, "build");
    assert_eq!(unchanged.sessions.len(), 1);
    let other = fixture.add_workspace("another");
    let fresh = app.open_workspace(other.to_str().unwrap()).await.unwrap();
    assert_eq!(fresh.agent, "coach");
    assert_eq!(fresh.default_agent.as_deref(), Some("coach"));
    let shadowed = app
        .open_workspace(fixture.workspace.to_str().unwrap())
        .await
        .unwrap();
    assert_eq!(shadowed.agent, "build");
    assert_eq!(shadowed.default_agent, None);
    assert_eq!(shadowed.model_id, TEST_MODEL);
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn a_private_model_alias_is_never_an_implicit_choice_or_draft_baseline() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    configure(&fixture, "coach");
    fixture
        .paths
        .auth_store()
        .save_api_key("retired", "private-model-12345")
        .unwrap();
    std::fs::write(
        fixture.paths.global_agents_dir.join("coach.md"),
        "---\ndescription: My reviewer\nmode: primary\nmodel: private-model-12345\n---\nTrusted prompt",
    ).unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let initial = app.bootstrap().await.unwrap();
    assert_eq!(initial.default_agent, None);
    assert_eq!(initial.agent, "build");
    assert!(initial.agents.is_empty());
    assert!(!serde_json::to_string(&initial)
        .unwrap()
        .contains("private-model-12345"));
    let error = app.begin_new_thread().await.unwrap_err();
    assert!(!error.contains("private-model-12345"));
    assert!(app.bootstrap().await.unwrap().sessions.is_empty());
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}
