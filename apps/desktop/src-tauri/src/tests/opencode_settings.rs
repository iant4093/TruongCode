use super::*;

const INPUT: &str = r#"{
    "model":"anthropic/cheap-model",
    "agents":{"compaction":{"model":{"providerID":"anthropic","model":"test-model"}}},
    "compaction":{"auto":false,"keep":{"tokens":777}},
    "permission":{"shell":"allow"},
    "mcp":{"other":{"type":"local","command":["never-run"]}},
    "provider":{"options":{"apiKey":"private-credential"}},
    "small_model":"unknown/secret-alias"
}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_settings_ipc_limits_review_to_the_main_window_and_updates_only_chosen_fields() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let workspace = workspace_key(&fixture.workspace);
    let path = fixture.workspace.join("opencode.jsonc");
    let project = fixture.read_workspace_file("opencode.toml");
    let config = &fixture.paths.global_config;
    let original = "# local preferences\n[permissions]\nshell='deny' # stay protected\n";
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(config, original).unwrap();
    std::fs::write(&path, INPUT).unwrap();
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
    let args = json!({"workspacePath":workspace,"path":path});
    assert!(invoke_ipc(&detached, "preview_opencode_settings", args.clone()).is_err());
    let receipt = invoke_ipc(&main, "preview_opencode_settings", args).unwrap();
    let token = receipt["review_id"].as_str().unwrap();
    assert!(Uuid::parse_str(token).is_ok());
    assert_eq!(receipt.as_object().unwrap().len(), 4);
    assert_eq!(
        receipt["choices"],
        json!([
            {"key":"default_model","value":"anthropic/cheap-model","current":null,"ready":true},
            {"key":"compaction_model","value":"anthropic/test-model","current":null,"ready":true},
            {"key":"automatic","value":"false","current":null,"ready":true},
            {"key":"keep_tokens","value":"777","current":null,"ready":true},
        ])
    );
    for private in [
        "private-credential",
        "secret-alias",
        "never-run",
        "local preferences",
        "desktop-test-key",
        "opencode.jsonc",
    ] {
        assert!(!receipt.to_string().contains(private));
    }
    assert_eq!(std::fs::read_to_string(config).unwrap(), original);
    let args = json!({"workspacePath":workspace,"reviewId":token,"selected":["compaction_model","keep_tokens"]});
    assert!(invoke_ipc(&detached, "apply_opencode_settings", args.clone()).is_err());
    let updated = invoke_ipc(&main, "apply_opencode_settings", args.clone()).unwrap();
    assert!(invoke_ipc(&main, "apply_opencode_settings", args).is_err());
    assert_eq!(updated["compaction"]["saved"]["model"], TEST_MODEL);
    assert_eq!(updated["compaction"]["saved"]["keep_tokens"], 777);
    assert_eq!(updated["compaction"]["saved"]["automatic"], true);
    let saved = std::fs::read_to_string(config).unwrap();
    assert!(saved.contains("# stay protected"));
    let saved = saved.parse::<toml::Table>().unwrap();
    assert!(
        saved.get("mcp").is_none()
            && saved.get("provider").is_none()
            && saved.get("default_model").is_none()
    );
    assert_eq!(saved["permissions"]["shell"].as_str(), Some("deny"));
    assert_eq!(fixture.read_workspace_file("opencode.toml"), project);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), INPUT);
    assert_eq!(runtime.bootstrap().await.unwrap().session.unwrap().id, chat);
    assert_eq!(provider.request_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_settings_ipc_binds_builtin_default_to_the_selected_file_and_routes() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let workspace = workspace_key(&fixture.workspace);
    let path = fixture.workspace.join("opencode.jsonc");
    let config = &fixture.paths.global_config;
    let previous = "# local rules\n[permissions]\nshell='deny'\n";
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(config, previous).unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let preview = |input: &str| {
        std::fs::write(&path, input).unwrap();
        let receipt = invoke_ipc(
            &main,
            "preview_opencode_settings",
            json!({"workspacePath":workspace,"path":path}),
        )
        .unwrap();
        assert!(!receipt.to_string().contains("private-"));
        receipt
    };
    let apply = |receipt: &Value, selected: Value| {
        invoke_ipc(
            &main,
            "apply_opencode_settings",
            json!({"workspacePath":workspace,"reviewId":receipt["review_id"],"selected":selected}),
        )
    };
    let selected = || json!(["default_agent"]);
    let restricted = preview(r#"{"default_agent":"build","permission":{"shell":"private-deny"}}"#);
    assert_eq!(restricted["default_agent_notice"], "policy");
    assert_eq!(restricted["choices"], json!([]));
    assert!(apply(&restricted, selected()).is_err());
    let source = r#"{
        // The workspace pins the same model for both modes.
        "default_agent":"plan",
        "agent":{"plan":{"model":"anthropic/cheap-model"}},
        "compaction":{"auto":false},
    }"#;
    let stale = preview(source);
    assert_eq!(
        stale["choices"][0],
        json!({"key":"default_agent","value":"plan","current":null,"ready":true})
    );
    std::fs::write(&path, r#"{"default_agent":"build"}"#).unwrap();
    assert!(apply(&stale, selected()).is_err());
    let mixed = preview(source);
    assert!(apply(&mixed, json!(["default_agent", "plan_model"])).is_err());
    assert_eq!(std::fs::read_to_string(config).unwrap(), previous);
    let fresh = preview(source);
    apply(&fresh, selected()).unwrap();
    assert!(apply(&fresh, selected()).is_err());
    let saved = std::fs::read_to_string(config)
        .unwrap()
        .parse::<toml::Table>()
        .unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved["permissions"]["shell"].as_str(), Some("deny"));
    assert_eq!(saved["default_agent"].as_str(), Some("plan"));
    assert_eq!(provider.request_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_settings_ipc_rejects_old_reviews_changed_files_or_permissions_and_stale_windows()
{
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let workspace = workspace_key(&fixture.workspace);
    let path = fixture.workspace.join("opencode.json");
    std::fs::write(&path, INPUT).unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let preview = || {
        invoke_ipc(
            &main,
            "preview_opencode_settings",
            json!({"workspacePath":workspace,"path":path}),
        )
        .unwrap()["review_id"]
            .clone()
    };
    let refused = |id: Value, owner: &str, keys: Value| {
        let error = invoke_ipc(
            &main,
            "apply_opencode_settings",
            json!({"workspacePath":owner,"reviewId":id,"selected":keys}),
        )
        .unwrap_err();
        assert!(!error.to_string().contains("private-credential"));
        assert!(!error.to_string().contains("opencode.json"));
    };
    let retired = preview();
    let active = preview();
    let selected = || json!(["keep_tokens"]);
    refused(retired, &workspace, selected());
    refused(active.clone(), "/wrong", selected());
    std::fs::write(&path, format!("// new comment\n{INPUT}")).unwrap();
    refused(active, &workspace, selected());
    for keys in [
        json!([]),
        json!(["mcp"]),
        json!(["keep_tokens", "keep_tokens"]),
        json!(["background"]),
    ] {
        refused(preview(), &workspace, keys);
    }
    let old = preview();
    runtime.disconnect_reviews(false);
    refused(old, &workspace, selected());
    let stale = preview();
    let config = &fixture.paths.global_config;
    assert!(!config.exists());
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(config, "# external edit").unwrap();
    refused(stale, &workspace, selected());
    assert_eq!(std::fs::read_to_string(config).unwrap(), "# external edit");
    let active = preview();
    fixture.write_workspace_file(
        "opencode.toml",
        &format!(
            "{}\n[permissions]\nshell='deny'\n",
            fixture.read_workspace_file("opencode.toml")
        ),
    );
    refused(active, &workspace, selected());
    assert_eq!(std::fs::read_to_string(config).unwrap(), "# external edit");
    let error = invoke_ipc(
        &main,
        "preview_opencode_settings",
        json!({"workspacePath":workspace,"path":fixture.paths.auth_file}),
    )
    .unwrap_err();
    assert!(!error.to_string().contains("auth.toml"));
    assert_eq!(provider.request_count(), 0);
}
