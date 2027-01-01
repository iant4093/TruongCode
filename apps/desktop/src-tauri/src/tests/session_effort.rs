use super::*;
use opencode_storage::repository::SqliteRepository;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_selection_is_saved_per_chat_and_rejected_on_incompatible_models() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &format!("{}/responses", provider.base_url));
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let contents = std::fs::read_to_string(path).unwrap().replace(
        "id = \"gpt-test\"",
        "id = \"gpt-test\"\nreasoning_efforts = [\"persistent\"]",
    );
    std::fs::write(path, contents).unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let session = app.new_session().await.unwrap().session.id;
    app.rename_session("Test follow-through").await.unwrap();
    assert!(app.set_reasoning_effort(Some("persistent")).await.is_err());
    let selected = app.set_model("gpt-test").await.unwrap();
    assert!(selected
        .reasoning_variants
        .iter()
        .any(|item| item.id == "persistent" && item.label == "Persistent"));
    let persistent = app.set_reasoning_effort(Some("persistent")).await.unwrap();
    assert_eq!(
        persistent.reasoning_effort,
        Some(ReasoningEffort::Persistent)
    );
    app.new_session().await.unwrap();
    app.set_reasoning_effort(Some("default")).await.unwrap();
    app.shutdown().await;
    let (restart, _) = start_runtime(&fixture).await;
    let restored = restart.load_session(&session.to_string()).await.unwrap();
    assert_eq!(restored.reasoning_effort, Some(ReasoningEffort::Persistent));
    let disabled = restart.set_reasoning_effort(Some("default")).await.unwrap();
    assert_eq!(disabled.reasoning_effort, None);
    restart.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_chat_effort_survives_switch_fork_restart_and_hidden_turns() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("First response")),
        ScriptedTurn::new(text_turn("Second response")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let first = app.new_session().await.unwrap().session.id;
    // Use a named chat so a cold start cannot prune a blank draft.
    app.rename_session("Extended review").await.unwrap();
    app.set_reasoning_effort(Some("max")).await.unwrap();
    let second = app.new_session().await.unwrap();
    assert_eq!(second.reasoning_effort, Some(ReasoningEffort::Max));
    let second = second.session.id;
    app.rename_session("Short review").await.unwrap();
    app.set_reasoning_effort(Some("default")).await.unwrap();
    let restored = app.load_session(&first.to_string()).await.unwrap();
    assert_eq!(restored.reasoning_effort, Some(ReasoningEffort::Max));
    assert_eq!(
        app.bootstrap().await.unwrap().reasoning_effort,
        restored.reasoning_effort
    );
    app.send_prompt("Use the longer budget").await.unwrap();
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    let fork = app.fork_session(Some(&first.to_string())).await.unwrap();
    assert_eq!(fork.reasoning_effort, Some(ReasoningEffort::Max));
    assert_ne!(fork.session.unwrap().id, first);
    // This changes the default for new chats without changing either source.
    app.set_reasoning_effort(Some("high")).await.unwrap();
    app.shutdown().await;

    let (app, sink) = start_runtime(&fixture).await;
    let first_view = app.load_session(&first.to_string()).await.unwrap();
    assert_eq!(first_view.reasoning_effort, Some(ReasoningEffort::Max));
    app.send_prompt_to_session(&second.to_string(), "Keep the provider default")
        .await
        .unwrap();
    wait_for_turn_finished(&sink, second, EVENT_TIMEOUT).await;
    let active = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(active.session.unwrap().id, first);
    assert_eq!(active.reasoning_effort, Some(ReasoningEffort::Max));
    let second_view = app.load_session(&second.to_string()).await.unwrap();
    assert_eq!(second_view.reasoning_effort, None);
    assert!(app
        .bootstrap()
        .await
        .unwrap()
        .warnings
        .iter()
        .all(|w| !w.contains("does not support the saved")));
    let next = app.new_session().await.unwrap();
    assert_eq!(next.reasoning_effort, Some(ReasoningEffort::High));
    let turns: Vec<Value> = non_title_requests(&provider)
        .iter()
        .map(|body| serde_json::from_str(body).unwrap())
        .collect();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["thinking"]["budget_tokens"], 16000);
    assert!(turns[1].get("thinking").is_none());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn efforts_are_scoped_to_the_current_primary_and_project_default_takes_precedence() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    write_custom_agent(&fixture,"critic",&format!("---\ndescription: Review drafts\nmode: primary\nmodel: {CHEAP_MODEL}\n---\nCheck the details.\n"));
    let (app, _) = start_runtime(&fixture).await;
    let id = app.new_session().await.unwrap().session.id;
    app.rename_session("Budget check").await.unwrap();
    app.set_reasoning_effort(Some("max")).await.unwrap();
    app.set_agent("critic").await.unwrap();
    app.set_reasoning_effort(Some("low")).await.unwrap();
    let default_agent = app.set_agent("build").await.unwrap();
    assert_eq!(default_agent.reasoning_effort, Some(ReasoningEffort::Max));
    let critic = app.set_agent("critic").await.unwrap();
    assert_eq!(critic.reasoning_effort, Some(ReasoningEffort::Low));
    assert_eq!(critic.model_id, CHEAP_MODEL);
    app.shutdown().await;
    let config = &fixture.paths.project_config;
    let contents = std::fs::read_to_string(config).unwrap();
    std::fs::write(config, format!("reasoning_effort = 'default'\n{contents}")).unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let chat = app.load_session(&id.to_string()).await.unwrap();
    assert_eq!(chat.agent, "critic");
    assert_eq!(chat.reasoning_effort, None);
    assert!(app.set_reasoning_effort(Some("high")).await.is_err());
    assert_eq!(app.bootstrap().await.unwrap().reasoning_effort, None);
    app.shutdown().await;
    std::fs::write(config, contents).unwrap();
    let (app, _) = start_runtime(&fixture).await;
    assert_eq!(
        app.load_session(&id.to_string())
            .await
            .unwrap()
            .reasoning_effort,
        Some(ReasoningEffort::Low)
    );
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changing_effort_never_cancels_an_active_turn_or_overwrites_a_moved_chat() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("review.txt", "waiting")),
        ScriptedTurn::new(text_turn("finished")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    let (app, sink) = start_runtime(&fixture).await;
    let id = app.new_session().await.unwrap().session.id;
    app.set_reasoning_effort(Some("low")).await.unwrap();
    let saved = std::fs::read(&fixture.paths.global_config).unwrap();
    app.send_prompt("Write the review").await.unwrap();
    let Some(AgentEvent::PermissionRequested { request }) = wait_for_event(
        &sink,
        |e| matches!(e,AgentEvent::PermissionRequested{request} if request.session_id==id),
        EVENT_TIMEOUT,
    )
    .await
    else {
        panic!("Missing approval")
    };
    let live = app.bootstrap().await.unwrap();
    let model_error = app
        .set_model_for(CHEAP_MODEL, None, Some(picker_target(&live)))
        .await
        .unwrap_err();
    assert!(
        model_error.contains("Finish the running turn"),
        "{model_error}"
    );
    assert!(app
        .set_agent_for("build", Some(picker_target(&live)))
        .await
        .is_err());
    assert!(app.bootstrap().await.unwrap().busy);
    let error = app.set_reasoning_effort(Some("high")).await.unwrap_err();
    assert!(error.contains("Finish the running turn"), "{error}");
    assert!(app.bootstrap().await.unwrap().busy);
    assert!(app
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    wait_for_turn_finished(&sink, id, EVENT_TIMEOUT).await;
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(
        std::fs::read_to_string(fixture.workspace.join("review.txt")).unwrap(),
        "waiting"
    );
    let other = fixture.add_workspace("different");
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    db.move_session_to_workspace(id, other.to_string_lossy())
        .unwrap();
    assert!(app.set_reasoning_effort(Some("max")).await.is_err());
    assert_eq!(std::fs::read(&fixture.paths.global_config).unwrap(), saved);
    assert_eq!(
        app.bootstrap().await.unwrap().reasoning_effort,
        Some(ReasoningEffort::Low)
    );
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn draft_picker_cannot_follow_a_tab_change_and_does_not_stop_a_background_turn() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("hidden-turn.txt", "approved")),
        ScriptedTurn::new(text_turn("Completed.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    let (app, sink) = start_runtime(&fixture).await;
    let draft = app.begin_new_thread().await.unwrap();
    assert!(draft.session.is_none());
    let target = crate::app::EffortTarget {
        session_id: None,
        workspace: draft.workspace_path,
        model: draft.model_id,
        agent: draft.agent,
    };
    let running = app.new_session().await.unwrap().session.id;
    app.set_reasoning_effort(Some("low")).await.unwrap();
    assert!(app
        .set_reasoning_effort_for(Some("max"), Some(target.clone()))
        .await
        .is_err());
    app.send_prompt("Write the test file").await.unwrap();
    let Some(AgentEvent::PermissionRequested {request}) = wait_for_event(
        &sink, |event|matches!(event,AgentEvent::PermissionRequested{request} if request.session_id==running),
        EVENT_TIMEOUT
    ).await else {panic!("missing prompt")};
    let before = app.begin_new_thread().await.unwrap();
    assert!(before.session.is_none());
    let after = app
        .set_reasoning_effort_for(Some("max"), Some(target.clone()))
        .await
        .unwrap();
    assert_eq!(after.reasoning_effort, Some(ReasoningEffort::Max));
    assert!(after.session.is_none());
    assert!(app
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    wait_for_turn_finished(&sink, running, EVENT_TIMEOUT).await;
    assert_eq!(
        std::fs::read_to_string(fixture.workspace.join("hidden-turn.txt")).unwrap(),
        "approved"
    );
    let previous = app.load_session(&running.to_string()).await.unwrap();
    assert_eq!(previous.reasoning_effort, Some(ReasoningEffort::Low));
    assert!(app
        .set_reasoning_effort_for(None, Some(target))
        .await
        .is_err());
    let next = app.new_session().await.unwrap();
    assert_eq!(next.reasoning_effort, Some(ReasoningEffort::Max));
    app.shutdown().await;
    provider.shutdown().await;
}

pub(super) fn picker_target(snapshot: &crate::dto::WorkspaceSnapshot) -> crate::app::EffortTarget {
    crate::app::EffortTarget {
        session_id: snapshot.session.as_ref().map(|s| s.id),
        workspace: snapshot.workspace_path.clone(),
        agent: snapshot.agent.clone(),
        model: snapshot.model_id.clone(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn confirmed_single_model_fallback_repairs_only_the_reviewed_session_and_survives_restart() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let both = std::fs::read_to_string(path).unwrap();
    let single = both.rsplit_once("[[models]]").unwrap().0;
    std::fs::write(path, single).unwrap();
    let project = std::fs::read_to_string(&fixture.paths.project_config)
        .unwrap()
        .replace(CHEAP_MODEL, TEST_MODEL);
    std::fs::write(&fixture.paths.project_config, &project).unwrap();
    let global = std::fs::read(&fixture.paths.global_config).ok();
    let (app, _) = start_runtime(&fixture).await;
    let prior = app.new_session().await.unwrap().session;
    let workspace = app.bootstrap().await.unwrap().workspace_path;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let saved = repo
        .create_session(&opencode_storage::repository::NewSession::new(
            workspace,
            CHEAP_MODEL,
        ))
        .unwrap();
    app.load_session(&saved.id.to_string()).await.unwrap();
    let snapshot = app.bootstrap().await.unwrap();
    assert_eq!(snapshot.model_id, TEST_MODEL);
    assert_eq!(snapshot.base_model_id, TEST_MODEL);
    assert_eq!(snapshot.models.len(), 1);
    assert_eq!(snapshot.session.as_ref().unwrap().model_id, CHEAP_MODEL);

    let host = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    host.manage(Arc::clone(&app));
    let view = WebviewWindowBuilder::new(&host, "main", Default::default())
        .build()
        .unwrap();
    let mut args = json!({"modelId": TEST_MODEL, "target": {
        "session_id": saved.id, "workspace": saved.workspace_path,
        "agent": "build", "model": TEST_MODEL
    }});
    let old = invoke_ipc(&view, "set_model", args.clone()).unwrap();
    assert_eq!(old["session"]["model_id"], CHEAP_MODEL);
    args["fallback"] = json!({
        "saved_model": CHEAP_MODEL, "created_at": saved.created_at, "provider": "anthropic"
    });
    for (field, value) in [
        ("saved_model", json!("another")),
        ("created_at", json!(saved.created_at + 1)),
        ("provider", json!("other-provider")),
    ] {
        let mut stale = args.clone();
        stale["fallback"][field] = value;
        assert!(invoke_ipc(&view, "set_model", stale).is_err());
    }
    let mut missing = args.clone();
    missing.as_object_mut().unwrap().remove("target");
    assert!(invoke_ipc(&view, "set_model", missing).is_err());
    let mut preset = args.clone();
    preset["preset"] = json!({"workspace": saved.workspace_path, "session_id":saved.id, "provider":"anthropic", "effort":"default"});
    assert!(invoke_ipc(&view, "set_model", preset).is_err());

    // A catalog refresh may restore the original target, or change the
    // destination without changing the ID. Both require a fresh decision.
    for changed in [
        both.clone(),
        single.replace(&provider.base_url, "http://127.0.0.1:1"),
    ] {
        std::fs::write(path, changed).unwrap();
        assert!(invoke_ipc(&view, "set_model", args.clone()).is_err());
    }
    assert_eq!(
        repo.get_session(saved.id).unwrap().unwrap().model_id,
        CHEAP_MODEL
    );
    std::fs::write(path, single).unwrap();
    args["picker"] = json!(snapshot.picker.as_ref().unwrap());
    let mut expired = args.clone();
    expired["picker"]["catalog"] = json!("a".repeat(64));
    assert!(invoke_ipc(&view, "set_model", expired).is_err());
    assert_eq!(
        repo.get_session(saved.id).unwrap().unwrap().model_id,
        CHEAP_MODEL
    );
    let fixed = invoke_ipc(&view, "set_model", args.clone()).unwrap();
    assert_eq!(fixed["session"]["model_id"], TEST_MODEL);
    assert_eq!(fixed["session"]["created_at"], saved.created_at);
    assert_eq!(fixed["model_id"], TEST_MODEL);
    assert_eq!(fixed["base_model_id"], TEST_MODEL);
    assert_eq!(fixed["agent"], "build");
    assert!(invoke_ipc(&view, "set_model", args).is_err());
    assert_eq!(
        repo.get_session(prior.id).unwrap().unwrap().model_id,
        TEST_MODEL
    );
    assert_eq!(std::fs::read(&fixture.paths.global_config).ok(), global);
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).unwrap(),
        project
    );
    app.shutdown().await;
    let (restarted, _) = start_runtime(&fixture).await;
    let restored = restarted.load_session(&saved.id.to_string()).await.unwrap();
    assert_eq!(restored.session.model_id, TEST_MODEL);
    assert_eq!(restored.model_id, TEST_MODEL);
    assert_eq!(provider.request_count(), 0);
    restarted.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_fallback_expires_if_another_window_changes_the_chat_before_confirmation() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let first = app.new_session().await.unwrap();
    let workspace = app.bootstrap().await.unwrap().workspace_path;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let saved = repo
        .create_session(&opencode_storage::repository::NewSession::new(
            workspace,
            "missing-model",
        ))
        .unwrap();
    app.load_session(&saved.id.to_string()).await.unwrap();
    let before = app.bootstrap().await.unwrap();
    assert_eq!(before.model_id, TEST_MODEL);
    let target = picker_target(&before).into();
    let fallback = crate::app::ModelFallback {
        created_at: saved.created_at,
        saved_model: saved.model_id.clone(),
        provider: "anthropic".into(),
    };
    repo.set_session_agent(saved.id, Some("other")).unwrap();
    assert!(app
        .confirm_model_fallback(TEST_MODEL, &target, &fallback)
        .await
        .is_err());
    assert_eq!(
        repo.get_session_agent(saved.id).unwrap().as_deref(),
        Some("other")
    );
    repo.set_session_agent(saved.id, None).unwrap();

    app.load_session(&first.session.id.to_string())
        .await
        .unwrap();
    assert!(app
        .confirm_model_fallback(TEST_MODEL, &target, &fallback)
        .await
        .is_err());
    assert_eq!(
        repo.get_session(saved.id).unwrap().unwrap().model_id,
        saved.model_id
    );
    app.load_session(&saved.id.to_string()).await.unwrap();

    repo.update_session_model(saved.id, CHEAP_MODEL).unwrap();
    assert!(app
        .confirm_model_fallback(TEST_MODEL, &target, &fallback)
        .await
        .is_err());
    assert_eq!(
        repo.get_session(saved.id).unwrap().unwrap().model_id,
        CHEAP_MODEL
    );
    assert_eq!(provider.request_count(), 0);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delayed_model_and_agent_picks_cannot_follow_another_tab_or_replace_a_new_primary() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    write_custom_agent(&fixture,"critic",&format!("---\ndescription: Review drafts\nmode: primary\nmodel: {CHEAP_MODEL}\n---\nCheck the details.\n"));
    let (app, _) = start_runtime(&fixture).await;
    let draft = app.begin_new_thread().await.unwrap();
    app.new_session().await.unwrap();
    app.set_reasoning_effort(Some("high")).await.unwrap();
    let first = app.bootstrap().await.unwrap();
    let target = picker_target(&first);
    let current = app.new_session().await.unwrap().session.id;
    let file = std::fs::read(&fixture.paths.global_config).unwrap();
    let original = app.bootstrap().await.unwrap();
    for stale in [picker_target(&draft), target] {
        assert!(app
            .set_agent_for("critic", Some(stale.clone()))
            .await
            .is_err());
        assert!(app
            .set_model_for(CHEAP_MODEL, None, Some(stale.clone()))
            .await
            .is_err());
        assert!(app
            .set_model_for(TEST_MODEL, None, Some(stale))
            .await
            .is_err());
    }
    let old = picker_target(&original);
    let custom = app
        .set_agent_for("critic", Some(old.clone()))
        .await
        .unwrap();
    assert_eq!(custom.agent, "critic");
    assert_eq!(custom.model_id, CHEAP_MODEL);
    assert!(app
        .set_model_for(CHEAP_MODEL, None, Some(old.clone()))
        .await
        .is_err());
    assert!(app.set_agent_for("build", Some(old)).await.is_err());
    assert_eq!(std::fs::read(&fixture.paths.global_config).unwrap(), file);
    let switched = app
        .set_model_for(CHEAP_MODEL, None, Some(picker_target(&custom)))
        .await
        .unwrap();
    assert_eq!(switched.session.unwrap().id, current);
    assert_eq!(switched.agent, "build");
    assert_eq!(switched.base_model_id, CHEAP_MODEL);
    assert_eq!(switched.model_id, CHEAP_MODEL);
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    assert_eq!(db.get_session_agent(current).unwrap(), None);
    let previous = db.get_session(first.session.unwrap().id).unwrap().unwrap();
    assert_eq!(
        db.session_effort(&previous, "build", TEST_MODEL).unwrap(),
        Some(Some(ReasoningEffort::High))
    );
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paired_effort_keeps_the_custom_agent_and_combined_picks_are_all_or_nothing() {
    use crate::remote::{RemoteBackend, RemoteModelChoice};
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    write_custom_agent(&fixture,"critic",&format!("---\ndescription: Review drafts\nmode: primary\nmodel: {CHEAP_MODEL}\n---\nCheck the details.\n"));
    let (app, _) = start_runtime(&fixture).await;
    let id = app.new_session().await.unwrap().session.id;
    let view = app.set_agent("critic").await.unwrap();
    let target = picker_target(&view);
    app.apply_model_choice(
        target.clone().into(),
        RemoteModelChoice::Effort(Some("low".into())),
    )
    .await
    .unwrap();
    let saved = app.bootstrap().await.unwrap();
    assert_eq!(saved.agent, "critic");
    assert_eq!(saved.model_id, CHEAP_MODEL);
    assert_eq!(saved.base_model_id, TEST_MODEL);
    assert_eq!(saved.reasoning_effort, Some(ReasoningEffort::Low));
    let make = |effort: &str| RemoteModelChoice::Model {
        id: TEST_MODEL.into(),
        preset: Some(crate::app::ModelPresetInput {
            workspace: target.workspace.clone(),
            session_id: Some(id),
            effort: effort.into(),
            provider: "anthropic".into(),
        }),
    };
    let old = std::fs::read(&fixture.paths.global_config).unwrap();
    assert!(app
        .apply_model_choice(target.clone().into(), make("minimal"))
        .await
        .is_err());
    assert_eq!(std::fs::read(&fixture.paths.global_config).unwrap(), old);
    let unchanged = app.bootstrap().await.unwrap();
    assert_eq!(unchanged.agent, "critic");
    assert_eq!(unchanged.model_id, CHEAP_MODEL);
    assert_eq!(unchanged.reasoning_effort, Some(ReasoningEffort::Low));
    app.apply_model_choice(target.clone().into(), make("high"))
        .await
        .unwrap();
    let switched = app.bootstrap().await.unwrap();
    assert_eq!(switched.agent, "build");
    assert_eq!(switched.model_id, TEST_MODEL);
    assert_eq!(switched.reasoning_effort, Some(ReasoningEffort::High));
    assert!(app
        .apply_model_choice(target.into(), RemoteModelChoice::Effort(None))
        .await
        .is_err());
    assert_eq!(
        app.bootstrap().await.unwrap().reasoning_effort,
        Some(ReasoningEffort::High)
    );
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn targeted_effort_never_adopts_an_edited_endpoint_for_the_same_model_id() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    app.new_session().await.unwrap();
    let displayed = app.bootstrap().await.unwrap();
    let target = picker_target(&displayed);
    let before = std::fs::read(&fixture.paths.global_config).ok();
    let catalog = fixture.paths.model_catalog.as_ref().unwrap();
    let prior = std::fs::read(catalog).unwrap();
    write_reasoning_models(catalog, "http://127.0.0.1:1");
    let result = app
        .set_reasoning_effort_for(Some("high"), Some(target.clone()))
        .await;
    assert!(
        result.is_err(),
        "a picker cannot approve a different endpoint"
    );
    assert_eq!(std::fs::read(&fixture.paths.global_config).ok(), before);
    assert_eq!(
        app.bootstrap().await.unwrap().reasoning_effort,
        displayed.reasoning_effort
    );
    std::fs::write(catalog, prior).unwrap();
    let updated = app
        .set_reasoning_effort_for(Some("high"), Some(target))
        .await
        .unwrap();
    assert_eq!(updated.reasoning_effort, Some(ReasoningEffort::High));
    assert_eq!(provider.request_count(), 0);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn targeted_pickers_refuse_the_mode_another_window_changed_in_storage() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    write_custom_agent(
        &fixture,
        "critic",
        "---\ndescription: Review drafts\nmode: primary\n---\nCheck the details.\n",
    );
    let (app, _) = start_runtime(&fixture).await;
    let id = app.new_session().await.unwrap().session.id;
    let displayed = app.bootstrap().await.unwrap();
    let target = picker_target(&displayed);
    let before = std::fs::read(&fixture.paths.global_config).ok();
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    repo.update_session_mode(id, AgentMode::Plan).unwrap();
    assert!(app
        .set_reasoning_effort_for(Some("high"), Some(target.clone()))
        .await
        .is_err());
    assert!(app
        .set_agent_for("critic", Some(target.clone()))
        .await
        .is_err());
    assert!(app
        .set_model_for(CHEAP_MODEL, None, Some(target.clone()))
        .await
        .is_err());
    assert_eq!(std::fs::read(&fixture.paths.global_config).ok(), before);
    let row = repo.get_session(id).unwrap().unwrap();
    assert_eq!(row.mode, AgentMode::Plan);
    assert_eq!(row.model_id, TEST_MODEL);
    assert_eq!(repo.get_session_agent(id).unwrap(), None);
    repo.update_session_mode(id, displayed.mode).unwrap();
    let updated = app
        .set_model_for(CHEAP_MODEL, None, Some(target))
        .await
        .unwrap();
    assert_eq!(updated.model_id, CHEAP_MODEL);
    assert_eq!(provider.request_count(), 0);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn broken_saved_provider_keeps_history_readable_until_the_user_confirms_a_replacement() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let catalog = std::fs::read_to_string(path).unwrap();
    let single = catalog.rsplit_once("[[models]]").unwrap().0;
    let broken = format!("{single}\n[[models]]\nid = 'old-route'\nprovider = 'PRIVATE_PROVIDER'\ncontext_window = 4096\nmax_output = 512\n");
    std::fs::write(path, &broken).unwrap();
    let project = std::fs::read_to_string(&fixture.paths.project_config)
        .unwrap()
        .replace(CHEAP_MODEL, TEST_MODEL);
    std::fs::write(&fixture.paths.project_config, &project).unwrap();
    let global = std::fs::read(&fixture.paths.global_config).ok();
    let (app, _) = start_runtime(&fixture).await;
    let workspace = app.bootstrap().await.unwrap().workspace_path;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let saved = repo
        .create_session(
            &opencode_storage::repository::NewSession::new(&workspace, "old-route")
                .with_title("Prior chat"),
        )
        .unwrap();
    repo.append_message(&opencode_core::Message::text(
        saved.id,
        opencode_core::Role::User,
        "PRIVATE_PROMPT",
        saved.created_at + 1,
    ))
    .unwrap();
    let history = repo.load_messages(saved.id).unwrap();
    let selected = app.load_session(&saved.id.to_string()).await.unwrap();
    assert_eq!(selected.session.model_id, "old-route");
    assert_eq!(selected.model_id, TEST_MODEL);
    assert_eq!(selected.messages.len(), 1);
    let snapshot = app.bootstrap().await.unwrap();
    assert_eq!(snapshot.models.len(), 1);
    let target = picker_target(&snapshot).into();
    let fallback = crate::app::ModelFallback {
        created_at: saved.created_at,
        saved_model: saved.model_id.clone(),
        provider: "anthropic".into(),
    };
    let title = crate::app::TitleTarget {
        session_id: saved.id,
        created_at: Some(saved.created_at),
        workspace,
        title: saved.title.clone(),
    };
    for error in [
        app.send_prompt("PRIVATE_FOLLOWUP").await.unwrap_err(),
        app.generate_title(title).await.unwrap_err(),
        app.compact_now().await.unwrap_err(),
    ] {
        assert!(
            error.contains("provider") && error.contains("model"),
            "{error}"
        );
        assert!(!error.contains("PRIVATE_"));
    }
    for stale in [
        single.to_owned(),
        broken.replace("PRIVATE_PROVIDER", "another-absent-provider"),
        broken.replace("PRIVATE_PROVIDER", "anthropic"),
        broken.replace("4096", "8192"),
        format!("{broken}\n[[models]]\nid = 'old-route'\nprovider = 'anthropic'\ncontext_window = 4096\nmax_output = 512\n"),
    ] {
        std::fs::write(path, stale).unwrap();
        assert!(app.confirm_model_fallback(TEST_MODEL, &target, &fallback).await.is_err());
        assert_eq!(repo.get_session(saved.id).unwrap().unwrap().model_id, "old-route");
    }
    std::fs::write(path, &broken).unwrap();
    let updated = app
        .confirm_model_fallback(TEST_MODEL, &target, &fallback)
        .await
        .unwrap();
    assert_eq!(updated.session.unwrap().model_id, TEST_MODEL);
    assert_eq!(
        repo.get_session(saved.id).unwrap().unwrap().model_id,
        TEST_MODEL
    );
    assert_eq!(repo.load_messages(saved.id).unwrap(), history);
    assert_eq!(provider.request_count(), 0);
    assert_eq!(std::fs::read(&fixture.paths.global_config).ok(), global);
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).unwrap(),
        project
    );
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paired_fallback_repairs_only_the_reviewed_chat_and_preserves_effort() {
    use crate::app::{ModelFallback, PickerTarget};
    use crate::remote::{RemoteBackend, RemoteModelChoice};
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    write_reasoning_models(path, &provider.base_url);
    let catalog = format!("{}\n[[models]]\nid = 'old-route'\nprovider = 'removed-provider'\ncontext_window = 4096\nmax_output = 512\n", std::fs::read_to_string(path).unwrap());
    std::fs::write(path, &catalog).unwrap();
    // A Build chat cannot pin an effort to the fallback before adoption.
    // Seed the inherited preference and verify it becomes chat-local.
    let preference = &fixture.paths.global_config;
    std::fs::create_dir_all(preference.parent().unwrap()).unwrap();
    std::fs::write(preference, "reasoning_effort = 'high'\n").unwrap();
    let (app, _) = start_runtime(&fixture).await;
    let other = app.new_session().await.unwrap().session;
    let workspace = app.bootstrap().await.unwrap().workspace_path;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let saved = repo
        .create_session(&opencode_storage::repository::NewSession::new(
            workspace,
            "old-route",
        ))
        .unwrap();
    app.load_session(&saved.id.to_string()).await.unwrap();
    let prior = app.bootstrap().await.unwrap();
    assert_eq!(prior.reasoning_effort, Some(ReasoningEffort::High));
    let global = std::fs::read(&fixture.paths.global_config).ok();
    let target = || PickerTarget {
        owner: picker_target(&prior),
        picker: prior.picker.clone(),
    };
    let choice = || {
        RemoteModelChoice::Fallback(ModelFallback {
            created_at: saved.created_at,
            saved_model: saved.model_id.clone(),
            provider: "anthropic".into(),
        })
    };
    let unchanged = || {
        assert_eq!(
            repo.get_session(saved.id).unwrap().unwrap().model_id,
            saved.model_id
        )
    };
    app.apply_model_choice(
        picker_target(&prior).into(),
        RemoteModelChoice::Model {
            id: TEST_MODEL.into(),
            preset: None,
        },
    )
    .await
    .unwrap();
    unchanged();
    assert!(app
        .apply_model_choice(picker_target(&prior).into(), choice())
        .await
        .is_err());
    for changed in [
        catalog.replace("removed-provider", "anthropic"),
        catalog.replace(&provider.base_url, "http://127.0.0.1:1"),
    ] {
        std::fs::write(path, changed).unwrap();
        assert!(app.apply_model_choice(target(), choice()).await.is_err());
        unchanged();
    }
    std::fs::write(path, &catalog).unwrap();
    app.load_session(&other.id.to_string()).await.unwrap();
    assert!(app.apply_model_choice(target(), choice()).await.is_err());
    unchanged();
    app.load_session(&saved.id.to_string()).await.unwrap();
    app.apply_model_choice(target(), choice()).await.unwrap();
    let updated = app.bootstrap().await.unwrap();
    assert_eq!(updated.session.as_ref().unwrap().model_id, TEST_MODEL);
    assert_eq!(
        repo.get_session(saved.id).unwrap().unwrap().model_id,
        TEST_MODEL
    );
    assert_eq!(updated.reasoning_effort, prior.reasoning_effort);
    let stored = repo.get_session(saved.id).unwrap().unwrap();
    assert_eq!(
        repo.session_effort(&stored, "build", TEST_MODEL).unwrap(),
        Some(Some(ReasoningEffort::High))
    );
    let receipt = updated.picker.unwrap();
    let before = prior.picker.as_ref().unwrap();
    assert_eq!(receipt.catalog, before.catalog);
    assert_ne!(receipt.owner, before.owner);
    assert!(app.apply_model_choice(target(), choice()).await.is_err());
    assert_eq!(
        repo.get_session(other.id).unwrap().unwrap().model_id,
        other.model_id
    );
    assert_eq!(std::fs::read(&fixture.paths.global_config).ok(), global);
    assert_eq!(provider.request_count(), 0);
    app.shutdown().await;
    provider.shutdown().await;
}
