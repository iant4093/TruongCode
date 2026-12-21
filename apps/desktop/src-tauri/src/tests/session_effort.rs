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

fn picker_target(snapshot: &crate::dto::WorkspaceSnapshot) -> crate::app::EffortTarget {
    crate::app::EffortTarget {
        session_id: snapshot.session.as_ref().map(|s| s.id),
        workspace: snapshot.workspace_path.clone(),
        agent: snapshot.agent.clone(),
        model: snapshot.model_id.clone(),
    }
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
        target.clone(),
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
        .apply_model_choice(target.clone(), make("minimal"))
        .await
        .is_err());
    assert_eq!(std::fs::read(&fixture.paths.global_config).unwrap(), old);
    let unchanged = app.bootstrap().await.unwrap();
    assert_eq!(unchanged.agent, "critic");
    assert_eq!(unchanged.model_id, CHEAP_MODEL);
    assert_eq!(unchanged.reasoning_effort, Some(ReasoningEffort::Low));
    app.apply_model_choice(target.clone(), make("high"))
        .await
        .unwrap();
    let switched = app.bootstrap().await.unwrap();
    assert_eq!(switched.agent, "build");
    assert_eq!(switched.model_id, TEST_MODEL);
    assert_eq!(switched.reasoning_effort, Some(ReasoningEffort::High));
    assert!(app
        .apply_model_choice(target, RemoteModelChoice::Effort(None))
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
