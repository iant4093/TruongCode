use super::*;
use crate::app::{DraftSelection, EffortTarget};
use crate::dto::{CommandOverridesDto, WorkspaceSnapshot};
use opencode_storage::repository::SqliteRepository;

fn fixture(provider: &MockProvider) -> WorkspaceFixture {
    let f = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&f, &provider.base_url);
    let metadata = format!(
        "---\ndescription: Review drafts\nmode: primary\nmodel: {CHEAP_MODEL}\n---\nReview details.\n"
    );
    write_custom_agent(&f, "critic", &metadata);
    std::fs::create_dir_all(f.paths.global_config.parent().unwrap()).unwrap();
    std::fs::write(
        &f.paths.global_config,
        format!("# keep this comment\ndefault_model = '{TEST_MODEL}'\nreasoning_effort = 'high'\n"),
    )
    .unwrap();
    f
}

fn owner(view: &WorkspaceSnapshot) -> EffortTarget {
    EffortTarget {
        session_id: view.session.as_ref().map(|row| row.id),
        workspace: view.workspace_path.clone(),
        agent: view.agent.clone(),
        model: view.model_id.clone(),
    }
}

fn selection(base: &str, agent: &str, effort: Option<&str>) -> DraftSelection {
    DraftSelection {
        model_id: base.to_owned(),
        agent: agent.to_owned(),
        effective_model_id: Some(if agent == "critic" { CHEAP_MODEL } else { base }.to_owned()),
        effort: effort.map(str::to_owned),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsent_choices_are_local_until_the_actual_primary_takes_the_draft() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("Understood."))]).await;
    let f = fixture(&provider);
    let original = std::fs::read(&f.paths.global_config).unwrap();
    let (app, _) = start_runtime(&f).await;
    let initial = app.begin_new_thread().await.unwrap();
    let alternate = app
        .restore_new_thread_selection(
            owner(&initial),
            selection(CHEAP_MODEL, "build", Some("low")),
        )
        .await
        .unwrap();
    assert!(alternate.session.is_none());
    assert_eq!(alternate.base_model_id, CHEAP_MODEL);
    assert_eq!(alternate.reasoning_effort, Some(ReasoningEffort::Low));
    assert!(app
        .restore_new_thread_selection(owner(&initial), selection(TEST_MODEL, "critic", None))
        .await
        .is_err());
    let draft = app
        .restore_new_thread_selection(
            owner(&alternate),
            selection(TEST_MODEL, "critic", Some("default")),
        )
        .await
        .unwrap();
    assert_eq!(draft.base_model_id, TEST_MODEL);
    assert_eq!(draft.model_id, CHEAP_MODEL);
    assert_eq!(draft.agent, "critic");
    assert_eq!(draft.reasoning_effort, None);
    assert!(app.bootstrap().await.unwrap().session.is_none());
    assert_eq!(app.bootstrap().await.unwrap().reasoning_effort, None);
    let db = SqliteRepository::open(import_file_path(&f)).unwrap();
    assert!(db.list_sessions().unwrap().is_empty());
    assert_eq!(std::fs::read(&f.paths.global_config).unwrap(), original);
    assert!(provider.requests().is_empty());
    let id = app
        .send_prompt("Consider the draft.")
        .await
        .unwrap()
        .session_id;
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    let row = db.get_session(id).unwrap().unwrap();
    assert_eq!(row.model_id, TEST_MODEL);
    assert_eq!(db.get_session_agent(id).unwrap().as_deref(), Some("critic"));
    assert_eq!(
        db.session_effort(&row, "critic", CHEAP_MODEL).unwrap(),
        Some(None)
    );
    let wire: Value = serde_json::from_str(&non_title_requests(&provider)[0]).unwrap();
    assert_eq!(wire["model"], CHEAP_MODEL);
    assert!(wire.get("thinking").is_none());
    let next = app.begin_new_thread().await.unwrap();
    assert_eq!(next.agent, "build");
    assert_eq!(next.reasoning_effort, Some(ReasoningEffort::High));
    assert_eq!(std::fs::read(&f.paths.global_config).unwrap(), original);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restored_effort_applies_after_a_temporary_command_and_never_to_its_wire_request() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("Command completed.")),
        ScriptedTurn::new(text_turn("Regular response.")),
    ])
    .await;
    let f = fixture(&provider);
    let (app, _) = start_runtime(&f).await;
    let draft = app.begin_new_thread().await.unwrap();
    let chosen = app
        .restore_new_thread_selection(
            owner(&draft),
            selection(TEST_MODEL, "build", Some("default")),
        )
        .await
        .unwrap();
    assert_eq!(chosen.reasoning_effort, None);
    let command = CommandOverridesDto {
        model: Some(CHEAP_MODEL.into()),
        ..Default::default()
    };
    app.send_prompt_command("Use the secondary model", vec![], Some(command))
        .await
        .unwrap();
    let saved = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(saved.model_id, TEST_MODEL);
    assert_eq!(saved.reasoning_effort, None);
    app.send_prompt("Continue the original chat").await.unwrap();
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    let bodies: Vec<Value> = non_title_requests(&provider)
        .iter()
        .map(|body| serde_json::from_str(body).unwrap())
        .collect();
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["model"], CHEAP_MODEL);
    assert!(bodies[0]["thinking"]["budget_tokens"]
        .as_u64()
        .is_some_and(|value| value > 0));
    assert_eq!(bodies[1]["model"], TEST_MODEL);
    assert!(bodies[1].get("thinking").is_none());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_or_misrouted_drafts_never_write_or_override_a_real_chat() {
    let provider = MockProvider::start(vec![]).await;
    let f = fixture(&provider);
    let saved = std::fs::read(&f.paths.global_config).unwrap();
    let (app, _) = start_runtime(&f).await;
    let draft = app.begin_new_thread().await.unwrap();
    let mut changed = selection(TEST_MODEL, "critic", Some("max"));
    changed.effective_model_id = Some(TEST_MODEL.into());
    for invalid in [
        changed,
        selection("removed", "build", None),
        selection(TEST_MODEL, "unknown", None),
        selection(TEST_MODEL, "build", Some("minimal")),
        selection(TEST_MODEL, "build", Some("bad")),
    ] {
        assert!(app
            .restore_new_thread_selection(owner(&draft), invalid)
            .await
            .is_err());
        let view = app.bootstrap().await.unwrap();
        assert_eq!(owner(&view), owner(&draft));
        assert_eq!(view.reasoning_effort, draft.reasoning_effort);
    }
    let mut wrong = owner(&draft);
    wrong.workspace.push_str("/other");
    assert!(app
        .restore_new_thread_selection(wrong, selection(CHEAP_MODEL, "build", None))
        .await
        .is_err());
    let current = app.new_session().await.unwrap().session.id;
    for old in [owner(&draft), owner(&app.bootstrap().await.unwrap())] {
        assert!(app
            .restore_new_thread_selection(old, selection(CHEAP_MODEL, "build", None))
            .await
            .is_err());
    }
    let view = app.bootstrap().await.unwrap();
    assert_eq!(view.session.unwrap().id, current);
    assert_eq!(view.reasoning_effort, Some(ReasoningEffort::High));
    assert_eq!(std::fs::read(&f.paths.global_config).unwrap(), saved);
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn draft_selection_ipc_rejects_stale_or_partial_updates_and_allows_new_user_choice() {
    let provider = MockProvider::start(vec![]).await;
    let f = fixture(&provider);
    let saved = std::fs::read(&f.paths.global_config).unwrap();
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(shell.handle().clone()));
    let runtime = AppRuntime::start(f.options(), sink).await;
    shell.manage(Arc::clone(&runtime));
    let window = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    let initial = invoke_ipc(&window, "begin_new_thread", json!({})).unwrap();
    let target = json!({"session_id":null, "workspace":initial["workspace_path"],
        "model":initial["model_id"], "agent":initial["agent"]});
    let invoke = |args| invoke_ipc(&window, "restore_new_thread_selection", args);
    let selection = json!({"model_id":TEST_MODEL,"agent":"critic","effective_model_id":CHEAP_MODEL,"effort":"default"});
    assert!(invoke(json!({"selection":selection})).is_err());
    assert!(invoke(json!({"target":target, "selection":{"agent":"critic"}})).is_err());
    let draft = invoke(json!({"target":target,"selection":selection})).unwrap();
    assert_eq!(draft["agent"], "critic");
    assert_eq!(draft["model_id"], CHEAP_MODEL);
    assert_eq!(draft["base_model_id"], TEST_MODEL);
    assert_eq!(draft["reasoning_effort"], Value::Null);
    assert_eq!(draft["session"], Value::Null);
    assert_eq!(draft["sessions"], initial["sessions"]);
    assert!(invoke(json!({"target":target,"selection":selection})).is_err());
    assert_eq!(std::fs::read(&f.paths.global_config).unwrap(), saved);
    let updated = invoke_ipc(&window,"set_reasoning_effort",json!({"effort":"high",
        "target":{"session_id":null,"workspace":initial["workspace_path"],"agent":"critic","model":CHEAP_MODEL}
    })).unwrap();
    assert_eq!(updated["reasoning_effort"], "high");
    assert_eq!(updated["agent"], "critic");
    assert_eq!(updated["session"], Value::Null);
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_effort_stays_in_force_over_restored_draft_and_first_send() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("Done."))]).await;
    let f = fixture(&provider);
    let path = &f.paths.project_config;
    let previous = std::fs::read_to_string(path).unwrap();
    std::fs::write(path, format!("reasoning_effort = 'default'\n{previous}")).unwrap();
    let (app, _) = start_runtime(&f).await;
    let draft = app.begin_new_thread().await.unwrap();
    let restored = app
        .restore_new_thread_selection(owner(&draft), selection(CHEAP_MODEL, "build", Some("low")))
        .await
        .unwrap();
    assert_eq!(restored.reasoning_effort, None);
    assert_eq!(restored.model_id, CHEAP_MODEL);
    app.send_prompt("Proceed").await.unwrap();
    let current = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(current.reasoning_effort, None);
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 1);
    let body: Value = serde_json::from_str(&requests[0]).unwrap();
    assert!(body.get("thinking").is_none());
    app.shutdown().await;
    provider.shutdown().await;
}
