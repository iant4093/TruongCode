//! End-to-end opt-in against a private config. The command is intentionally
//! unusable: discovering a tool must never start or install a program.
use opencode_integrations::config::ConfigPaths;
use opencode_tui::runtime::{canonicalize_workspace, Runtime, RuntimeOptions};

#[tokio::test]
async fn workspace_cannot_activate_navigation_and_can_veto_a_trusted_opt_in() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let workspace = canonicalize_workspace(&workspace).unwrap();
    let models = root.join("models.toml");
    std::fs::write(
        &models,
        r#"
        [[providers]]
        id = "anthropic"
        kind = "anthropic"
        base_url = "http://127.0.0.1:9"
        api_key_env = "OPENCODE_RS_OUTLINE_TEST_API_KEY"
        [[models]]
        id = "outline-test"
        provider = "anthropic"
        context_window = 200000
        max_output = 16384
    "#,
    )
    .unwrap();
    let paths = ConfigPaths::from_roots(root.join("config"), root.join("data"), &workspace)
        .with_model_catalog(&models);
    std::fs::create_dir_all(&paths.global_config_dir).unwrap();
    paths
        .auth_store()
        .save_api_key("anthropic", "outline-fixture")
        .unwrap();
    for (enabled, project, count) in [
        (false, "[lsp]\ntool=true", 0),
        (true, "", 1),
        (true, "[lsp]\ntool=false", 0),
        (true, "lsp=false", 0),
    ] {
        let settings = format!(
            r#"
            default_model='outline-test'
            [agents.build]
            model='outline-test'
            [lsp]
            tool={enabled}
            [lsp.rust]
            command=['outline-test-no-server']
        "#
        );
        std::fs::write(&paths.global_config, settings).unwrap();
        std::fs::write(&paths.project_config, project).unwrap();
        let runtime = Runtime::build(
            RuntimeOptions::new(workspace.clone())
                .with_paths(paths.clone())
                .with_state_root(root.join("state")),
        )
        .await
        .unwrap();
        assert_eq!(
            runtime
                .live_tools()
                .iter()
                .filter(|tool| tool.name() == "lsp")
                .count(),
            count
        );
        assert_eq!(runtime.lsp.config().navigation_enabled, count == 1);
        runtime.shutdown().await;
    }
}
