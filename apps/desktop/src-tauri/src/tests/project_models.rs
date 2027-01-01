use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_report_project_model_declarations_without_disclosing_local_routes() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let global = &fixture.paths.global_config;
    let project = &fixture.paths.project_config;
    std::fs::create_dir_all(global.parent().unwrap()).unwrap();
    std::fs::write(global,format!("title_model='{TEST_MODEL}'\n[agents.explore]\nmodel='{CHEAP_MODEL}'\n[agents.general]\nmodel='{TEST_MODEL}'\n")).unwrap();
    let (host, _) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let overview = || invoke_ipc(&main, "get_settings_overview", json!({})).unwrap();
    let flags = |title: bool, explore: bool, general: bool| {
        json!({
            "workspace":workspace_key(&fixture.workspace),"title":title,"explore":explore,"general":general
        })
    };
    // Equal choices are still overrides. Build and Plan do not count.
    let before = overview();
    assert_eq!(before["project_model_overrides"], flags(false, true, false));
    let edited = invoke_ipc(&main, "set_subagent_model", json!({"model":TEST_MODEL})).unwrap();
    assert_eq!(edited["subagent_model"], TEST_MODEL);
    assert_eq!(edited["project_model_overrides"], flags(false, true, false));

    std::fs::write(project,format!("title_model='{TEST_MODEL}'\n[agents.explore]\n[agents.general]\nmodel='team-only-route'\n")).unwrap();
    let changed = overview();
    assert_eq!(changed["project_model_overrides"], flags(true, false, true));
    assert_eq!(changed["general_model"], TEST_MODEL);
    assert_eq!(changed["title_model"], TEST_MODEL);
    assert!(!changed.to_string().contains("team-only-route"));

    std::fs::write(project, "[agents.explore]\nmodel = [\n").unwrap();
    assert_eq!(
        overview().get("project_model_overrides"),
        Some(&Value::Null)
    );
    std::fs::remove_file(project).unwrap();
    assert_eq!(
        overview()["project_model_overrides"],
        flags(false, false, false)
    );
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switching_workspace_replaces_only_the_project_model_declarations() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let other = TempDir::new().unwrap();
    std::fs::write(
        other.path().join("opencode.toml"),
        format!("default_model='{TEST_MODEL}'\n[agents.general]\nmodel='{CHEAP_MODEL}'\n"),
    )
    .unwrap();
    let (host, _) = start_runtime(&fixture).await;
    let original = host
        .settings_overview()
        .await
        .unwrap()
        .project_model_overrides
        .unwrap();
    assert!(original.explore && !original.general && !original.title);
    assert_eq!(original.workspace, workspace_key(&fixture.workspace));
    host.open_workspace(&other.path().to_string_lossy())
        .await
        .unwrap();
    let next = host
        .settings_overview()
        .await
        .unwrap()
        .project_model_overrides
        .unwrap();
    assert_eq!(next.workspace, workspace_key(other.path()));
    assert!(!next.explore && next.general && !next.title);
    host.open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(
        host.settings_overview()
            .await
            .unwrap()
            .project_model_overrides,
        Some(original)
    );
    let offline =
        crate::settings::build_settings_overview(&fixture.paths.global_config, &toml::Table::new());
    assert!(offline.project_model_overrides.is_none());
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}
