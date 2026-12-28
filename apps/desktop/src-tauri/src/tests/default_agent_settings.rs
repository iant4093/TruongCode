use super::*;
use crate::app::default_agent::{Selection, CHANGED};
use crate::dto::NewChatAgentSettings;

fn setup(fixture: &WorkspaceFixture, source: &str) {
    let paths = &fixture.paths;
    std::fs::create_dir_all(&paths.global_agents_dir).unwrap();
    std::fs::write(&paths.global_config, source).unwrap();
    for (name, meta) in [
        (
            "coach",
            format!("mode: primary\nmodel: {CHEAP_MODEL}\npermission:\n  edit: deny"),
        ),
        ("helper", "mode: subagent".to_owned()),
        ("risk", "mode: all\npermission:\n  edit: ask".to_owned()),
        (
            "allowance",
            "mode: primary\npermission:\n  edit: allow".to_owned(),
        ),
        ("masked", "mode: primary".to_owned()),
    ] {
        std::fs::write(
            paths.global_agents_dir.join(format!("{name}.md")),
            format!("---\ndescription: Reviewer\n{meta}\n---\nPRIVATE_REVIEWER\n"),
        )
        .unwrap();
    }
    write_custom_agent(fixture, "masked", "---\nmode: primary\n---\nSHADOWED");
    write_custom_agent(fixture, "local", "---\nmode: primary\n---\nLOCAL");
}

async fn review(app: &AppRuntime) -> NewChatAgentSettings {
    app.settings_overview()
        .await
        .unwrap()
        .new_chat_agent
        .unwrap()
}

fn request(row: &NewChatAgentSettings, agent: &str) -> Selection {
    Selection {
        workspace_path: row.workspace_path.clone(),
        revision: row.revision.clone(),
        agent: agent.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_chat_settings_ipc_changes_only_future_chats_and_preserves_config() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let text =
        "# preference\r\ndefault_agent = 'build'  # saved\r\n[permissions]\r\nedit='ask'\r\n";
    setup(&fixture, text);
    let path = &fixture.paths.global_config;
    let project = std::fs::read(&fixture.paths.project_config).unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let detached = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let chat = runtime.new_session().await.unwrap().session.id;
    let row = review(&runtime).await;
    assert_eq!(row.selected.as_deref(), Some("build"));
    assert_eq!(
        row.choices
            .iter()
            .map(|a| a.id.as_str())
            .collect::<Vec<_>>(),
        ["build", "plan", "coach"]
    );
    assert_eq!(row.choices[2].model_id.as_deref(), Some(CHEAP_MODEL));
    assert_eq!(review(&runtime).await, row);
    let args = json!({"request":{"workspace_path":row.workspace_path,"revision":row.revision,"agent":"coach"}});
    assert_eq!(
        invoke_ipc(&detached, "set_default_agent", args.clone()).unwrap_err(),
        "This command is unavailable from this window."
    );
    for (owner, revision, id) in [
        ("wrong", row.revision.as_str(), "coach"),
        (&row.workspace_path, "wrong", "coach"),
        (&row.workspace_path, &row.revision, "risk"),
        (&row.workspace_path, &row.revision, "masked"),
        (&row.workspace_path, &row.revision, "local"),
    ] {
        let bad = json!({"request":{"workspace_path":owner,"revision":revision,"agent":id}});
        assert_eq!(
            invoke_ipc(&main, "set_default_agent", bad).unwrap_err(),
            CHANGED
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    }
    let result = invoke_ipc(&main, "set_default_agent", args.clone()).unwrap();
    assert_eq!(result["new_chat_agent"]["selected"], "coach");
    assert!(!result["new_chat_agent"]
        .to_string()
        .contains("PRIVATE_REVIEWER"));
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        text.replace("'build'", "\"coach\"")
    );
    assert_eq!(
        std::fs::read(&fixture.paths.project_config).unwrap(),
        project
    );
    assert_eq!(
        invoke_ipc(&main, "set_default_agent", args).unwrap_err(),
        CHANGED
    );
    let active = runtime.bootstrap().await.unwrap();
    assert_eq!(active.session.unwrap().id, chat);
    assert_eq!(active.agent, "build");
    assert_eq!(active.mode, AgentMode::Build);
    let fresh = runtime.begin_new_thread().await.unwrap();
    assert_eq!(fresh.agent, "coach");
    assert_eq!(fresh.model_id, CHEAP_MODEL);
    assert!(fresh.session.is_none());
    assert_eq!(fresh.sessions.len(), 1);
    let row = review(&runtime).await;
    runtime
        .set_default_agent(request(&row, "plan"))
        .await
        .unwrap();
    let retained = runtime.bootstrap().await.unwrap();
    assert_eq!(retained.agent, "coach");
    assert_eq!(retained.mode, AgentMode::Build);
    let pending = runtime.begin_new_thread().await.unwrap();
    assert_eq!(pending.mode, AgentMode::Plan);
    assert_eq!(pending.agent, "build");
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn unavailable_global_default_can_be_reset_without_echoing_it_or_starting_a_chat() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let text = "default_agent = 'private-route-12345'\n";
    setup(&fixture, text);
    fixture
        .paths
        .auth_store()
        .save_api_key("offline", "private-route-12345")
        .unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let row = review(&app).await;
    assert!(row.selected.is_none());
    assert!(!serde_json::to_string(&row)
        .unwrap()
        .contains("private-route-12345"));
    let next = app
        .set_default_agent(request(&row, "build"))
        .await
        .unwrap()
        .new_chat_agent
        .unwrap();
    assert_eq!(next.selected.as_deref(), Some("build"));
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).unwrap(),
        "default_agent = \"build\"\n"
    );
    let snap = app.bootstrap().await.unwrap();
    assert!(snap.session.is_none() && snap.sessions.is_empty());
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn stale_default_and_changed_agent_fail_closed_and_release_the_transition() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let text = "# untouched\n";
    setup(&fixture, text);
    let path = &fixture.paths.global_config;
    let (app, _) = start_runtime(&fixture).await;
    let row = review(&app).await;
    let external = "default_agent='plan'\n";
    std::fs::write(path, external).unwrap();
    assert_eq!(
        app.set_default_agent(request(&row, "coach"))
            .await
            .unwrap_err(),
        CHANGED
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), external);
    std::fs::write(path, text).unwrap();
    let definition = fixture.paths.global_agents_dir.join("coach.md");
    let before = std::fs::read(&definition).unwrap();
    std::fs::write(&definition, "---\nmode: primary\n---\nCHANGED").unwrap();
    assert_eq!(
        app.set_default_agent(request(&row, "coach"))
            .await
            .unwrap_err(),
        CHANGED
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    std::fs::write(&definition, before).unwrap();
    let (one, two) = tokio::join!(
        app.set_default_agent(request(&row, "coach")),
        app.set_default_agent(request(&row, "plan"))
    );
    assert_ne!(one.is_ok(), two.is_ok());
    let now = review(&app).await;
    assert_eq!(
        now.selected.as_deref(),
        Some(if one.is_ok() { "coach" } else { "plan" })
    );
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[test]
fn default_agent_editor_preserves_comments_bom_and_unrecognized_structures() {
    let body = "# retained\r\n[extra]\r\ncount=19\r\n";
    let source = format!("\u{feff}{body}");
    let result =
        crate::settings::edit_default_agent(&source, body.parse().unwrap(), "plan").unwrap();
    assert!(result.starts_with('\u{feff}'));
    assert!(result.ends_with(body));
    assert!(!result.replace("\r\n", "").contains('\n'));
    for text in [
        "[default_agent]\nfoo='bar'\n",
        "default_agent=[1,2]\n",
        "default_agent={foo='bar'}\n",
    ] {
        assert!(
            crate::settings::edit_default_agent(text, text.parse().unwrap(), "build").is_none()
        );
    }
}

#[tokio::test]
async fn changing_the_new_chat_default_rejects_a_retired_review_and_a_missing_model() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let source = "default_agent = 'plan'\n";
    setup(&fixture, source);
    std::fs::write(
        &fixture.paths.project_config,
        format!("[agents.plan]\nmodel='{CHEAP_MODEL}'\n"),
    )
    .unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let row = review(&app).await;
    app.disconnect_reviews(false);
    assert_eq!(
        app.set_default_agent(request(&row, "build"))
            .await
            .unwrap_err(),
        CHANGED
    );
    let current = review(&app).await;
    assert_ne!(current.revision, row.revision);
    assert_eq!(current.selected.as_deref(), Some("plan"));
    for name in ["build", "coach"] {
        let error = app
            .set_default_agent(request(&current, name))
            .await
            .unwrap_err();
        assert!(error.contains("Choose a configured model"));
        assert_eq!(
            std::fs::read_to_string(&fixture.paths.global_config).unwrap(),
            source
        );
    }
    let same = app
        .set_default_agent(request(&current, "plan"))
        .await
        .unwrap();
    assert_eq!(same.new_chat_agent, Some(current));
    let chat = app.new_session().await.unwrap();
    assert_eq!(chat.mode, AgentMode::Plan);
    assert_eq!(chat.model_id, CHEAP_MODEL);
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn a_hidden_running_turn_blocks_new_agent_edits_and_keeps_storage_unchanged() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("done"),
        Duration::from_secs(12),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    assert!(!fixture.paths.global_config.exists());
    let id = app.new_session().await.unwrap().session.id;
    let other = create_history_session(&fixture, &workspace_key(&fixture.workspace), "other");
    app.send_prompt("running").await.unwrap();
    app.load_session(&other.to_string()).await.unwrap();
    assert!(!app.bootstrap().await.unwrap().busy);
    let row = review(&app).await;
    let error = app
        .set_default_agent(request(&row, "plan"))
        .await
        .unwrap_err();
    assert!(error.contains("running chats"));
    assert!(!fixture.paths.global_config.exists());
    app.load_session(&id.to_string()).await.unwrap();
    app.cancel_turn().await.unwrap();
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    let row = review(&app).await;
    app.set_default_agent(request(&row, "plan")).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).unwrap(),
        "default_agent = \"plan\"\n"
    );
    assert_eq!(app.bootstrap().await.unwrap().mode, AgentMode::Build);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn switching_defaults_rolls_back_if_the_selected_chat_can_no_longer_rebuild() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let source = "# private-config\n";
    setup(&fixture, source);
    write_title_provider_models(
        fixture.paths.model_catalog.as_ref().unwrap(),
        &provider.base_url,
        &provider.base_url,
    );
    fixture
        .paths
        .auth_store()
        .save_api_key("titleprov", "second-provider-key")
        .unwrap();
    std::fs::write(
        &fixture.paths.project_config,
        format!("default_model='{TEST_MODEL}'\n[agents.plan]\nmodel='title-model'\n"),
    )
    .unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let id = app.new_session().await.unwrap().session.id;
    let row = review(&app).await;
    fixture
        .paths
        .auth_store()
        .remove_api_key("anthropic")
        .unwrap();
    let error = app
        .set_default_agent(request(&row, "plan"))
        .await
        .unwrap_err();
    assert!(error.starts_with("Could not save"));
    assert!(!error.contains("private-config") && !error.contains(TEST_API_KEY_ENV));
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).unwrap(),
        source
    );
    assert_eq!(app.bootstrap().await.unwrap().session.unwrap().id, id);
    fixture.seed_auth();
    let now = review(&app).await;
    app.set_default_agent(request(&now, "plan")).await.unwrap();
    assert_eq!(app.bootstrap().await.unwrap().session.unwrap().id, id);
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}
