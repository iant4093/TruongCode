use super::*;
use crate::app::{DraftSelection, EffortTarget};
use crate::dto::WorkspaceSnapshot;

fn target(s: &WorkspaceSnapshot) -> EffortTarget {
    EffortTarget {
        workspace: s.workspace_path.clone(),
        session_id: s.session.as_ref().map(|row| row.id),
        model: s.model_id.clone(),
        agent: s.agent.clone(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reload_ipc_reads_settings_and_agents_without_resetting_the_open_chat() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(shell.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    shell.manage(Arc::clone(&runtime));
    let window = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    invoke_ipc(&window, "new_session", json!({})).unwrap();
    let initial = invoke_ipc(&window, "bootstrap", json!({})).unwrap();
    let body = json!({"target":{"session_id":initial["session"]["id"],"workspace":initial["workspace_path"],
        "model":initial["model_id"], "agent":initial["agent"]}});
    let config = &fixture.paths.project_config;
    let previous = std::fs::read_to_string(config).unwrap();
    std::fs::write(config, format!("reasoning_effort = 'low'\n{previous}")).unwrap();
    write_custom_agent(
        &fixture,
        "reader",
        "---\nmode: primary\ndescription: Read changes\n---\nReview each change.\n",
    );
    let skill = fixture.paths.project_skills_dir.join("polish");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: Polish\ndescription: Check formatting.\n---\nRead notes.\n",
    )
    .unwrap();
    let cached = invoke_ipc(&window, "bootstrap", json!({})).unwrap();
    assert_ne!(cached["reasoning_effort"], "low");
    assert!(!cached["agents"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["name"] == "reader"));
    let updated = invoke_ipc(&window, "reload_workspace", body.clone()).unwrap();
    assert_eq!(updated["session"], initial["session"]);
    assert_eq!(updated["model_id"], initial["model_id"]);
    assert_eq!(updated["reasoning_effort"], "low");
    assert!(updated["agents"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["name"] == "reader"));
    assert!(runtime
        .composer_menu()
        .await
        .unwrap()
        .skills
        .iter()
        .any(|item| item.id == "polish"));
    let reader = runtime.set_agent("reader").await.unwrap();
    assert!(invoke_ipc(&window, "reload_workspace", body).is_err());
    assert_eq!(runtime.bootstrap().await.unwrap().agent, "reader");
    let kept = runtime.reload_workspace(target(&reader)).await.unwrap();
    assert_eq!(kept.agent, "reader");
    std::fs::remove_file(fixture.paths.project_agents_dir.join("reader.md")).unwrap();
    let normal = runtime.reload_workspace(target(&kept)).await.unwrap();
    assert_eq!(normal.agent, "build");
    assert_eq!(target(&normal).session_id, target(&reader).session_id);
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_reload_keeps_draft_choices_and_hides_config_values() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("Done."))]).await;
    let f = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&f, &provider.base_url);
    let (app, _) = start_runtime(&f).await;
    let initial = app.begin_new_thread().await.unwrap();
    let draft = app
        .restore_new_thread_selection(
            target(&initial),
            DraftSelection {
                model_id: TEST_MODEL.to_owned(),
                agent: "build".to_owned(),
                effective_model_id: Some(TEST_MODEL.to_owned()),
                effort: Some("low".into()),
            },
        )
        .await
        .unwrap();
    let config = &f.paths.project_config;
    let previous = std::fs::read(config).unwrap();
    std::fs::write(config, b"[malformed DO_NOT_ECHO_ME").unwrap();
    let error = app.reload_workspace(target(&draft)).await.unwrap_err();
    assert!(error.contains("settings"), "{error}");
    assert!(!error.contains("DO_NOT_ECHO_ME"));
    let cached = app.bootstrap().await.unwrap();
    assert_eq!(target(&cached), target(&draft));
    assert_eq!(cached.reasoning_effort, Some(ReasoningEffort::Low));
    std::fs::write(config, previous).unwrap();
    let retried = app.reload_workspace(target(&cached)).await.unwrap();
    assert_eq!(retried.reasoning_effort, Some(ReasoningEffort::Low));
    assert!(retried.session.is_none());
    app.send_prompt("Go").await.unwrap();
    let saved = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(saved.reasoning_effort, Some(ReasoningEffort::Low));
    assert!(app.reload_workspace(target(&retried)).await.is_err());
    assert_eq!(target(&app.bootstrap().await.unwrap()), target(&saved));
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reload_refuses_a_displayed_turn_but_keeps_background_work_running() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("BACKGROUND_COMPLETED"),
        Duration::from_millis(1600),
    )])
    .await;
    let f = WorkspaceFixture::new(&provider.base_url);
    let (app, sink) = start_runtime(&f).await;
    let current = app.new_session().await.unwrap().session.id;
    let busy = app.bootstrap().await.unwrap();
    app.send_prompt("Continue running").await.unwrap();
    let error = app.reload_workspace(target(&busy)).await.unwrap_err();
    assert!(error.contains("turn"), "{error}");
    let blank = app.begin_new_thread().await.unwrap();
    let refreshed = app.reload_workspace(target(&blank)).await.unwrap();
    assert!(refreshed.session.is_none());
    wait_for_turn_finished(&sink, current, EVENT_TIMEOUT).await;
    let previous = app.load_session(&current.to_string()).await.unwrap();
    assert_eq!(previous.session.id, current);
    assert!(serde_json::to_string(&previous.messages)
        .unwrap()
        .contains("BACKGROUND_COMPLETED"));
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_first_idle_snapshots_include_both_deferred_manager_edits() {
    let (turn, release) = ScriptedTurn::gated(text_turn("Done"));
    let provider = MockProvider::start(vec![turn]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let id = app.new_session().await.unwrap().session.id;
    app.send_prompt("hold the turn").await.unwrap();
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    app.save_custom_agent(custom_agent_input("arrived", "project"))
        .await
        .unwrap();
    app.save_custom_skill(custom_skill_input("written", "project"))
        .await
        .unwrap();
    let (busy, token) = app.snapshot_with_turn().await.unwrap();
    assert!(busy.busy && token.is_some());
    assert!(busy.agents.is_empty());

    let mut readers = tokio::task::JoinSet::new();
    let barrier = Arc::new(tokio::sync::Barrier::new(13));
    for _ in 0..12 {
        let ready = Arc::clone(&barrier);
        let reader = Arc::clone(&app);
        readers.spawn(async move {
            ready.wait().await;
            loop {
                let (snapshot, token) = reader.snapshot_with_turn().await.unwrap();
                assert_eq!(snapshot.session.as_ref().map(|row| row.id), Some(id));
                if !snapshot.busy {
                    assert!(token.is_none());
                    assert!(snapshot.agents.iter().any(|a| a.name == "arrived"));
                    return;
                }
                assert!(token.is_some());
                tokio::task::yield_now().await;
            }
        });
    }
    barrier.wait().await;
    release.send(()).unwrap();
    tokio::time::timeout(EVENT_TIMEOUT, async {
        while let Some(result) = readers.join_next().await {
            result.unwrap();
        }
    })
    .await
    .unwrap();
    assert!(app
        .composer_menu()
        .await
        .unwrap()
        .skills
        .iter()
        .any(|item| item.id == "written"));
    assert_eq!(app.set_agent("arrived").await.unwrap().agent, "arrived");
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_deferred_refresh_keeps_the_previous_display_and_retries_after_repair() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let initial = app.bootstrap().await.unwrap();
    let config = &fixture.paths.project_config;
    let original = std::fs::read_to_string(config).unwrap();
    std::fs::write(config, "invalid [config").unwrap();
    app.save_custom_agent(custom_agent_input("restored", "project"))
        .await
        .unwrap();
    let intact = app.snapshot().await.unwrap();
    assert_eq!(target(&intact), target(&initial));
    assert!(intact.agents.is_empty());
    std::fs::write(config, original).unwrap();
    let recovered = app.snapshot().await.unwrap();
    assert!(recovered.agents.iter().any(|a| a.name == "restored"));
    assert_eq!(target(&recovered), target(&initial));
    app.shutdown().await;
    provider.shutdown().await;
}
