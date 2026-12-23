use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_settings_require_a_matching_review_for_both_aliases() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let workspace = workspace_key(&fixture.workspace);
    let path = &fixture.paths.global_config;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original="# Local settings\n[permissions]\nshell = 'ask'\nread = 'deny' # keep the comment\n[permissions.bash]\n'private-command *' = 'deny'\n";
    std::fs::write(path, original).unwrap();
    let (host, _) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let chat = host.new_session().await.unwrap().session.id;
    let refresh = || invoke_ipc(&main, "get_settings_overview", json!({})).unwrap();
    let before = refresh();
    let current = before["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["action"] == "shell")
        .unwrap();
    assert_eq!(current["has_pattern_rules"], true);
    assert_eq!(current["pattern_count"], 1);
    let revision = before["permission_revision"].clone();
    assert_eq!(refresh()["permission_revision"], revision);
    let command = "set_permission_here";
    let replace = |revision: &Value, confirmed: bool| {
        json!({"request":{
        "workspace_path":workspace,"revision":revision,"action":"shell","effect":"ask","replace_patterns":confirmed}})
    };
    let valid = replace(&revision, true);
    for label in ["settings", "chat-side"] {
        let other = WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap();
        assert_eq!(
            invoke_ipc(&other, command, valid.clone()).unwrap_err(),
            "This command is unavailable from this window."
        );
    }
    for legacy in ["add_permission_rule", "remove_permission_rule"] {
        let rule = json!({"action":"shell","pattern":"private-command *","effect":"deny"});
        assert!(invoke_ipc(&main, legacy, rule.clone()).is_err());
        let mut rule = rule;
        rule["workspace_path"] = json!(workspace);
        rule["revision"] = revision.clone();
        let refused =
            invoke_ipc(&main, &format!("{legacy}_here"), json!({"request":rule})).unwrap_err();
        assert_eq!(refused, crate::app::permission_settings::CHANGED);
    }
    assert!(invoke_ipc(
        &main,
        "set_permission",
        json!({"action":"shell","effect":"ask"})
    )
    .is_err());
    let mut wrong = valid.clone();
    wrong["request"]["workspace_path"] = json!("/other");
    for invalid in [
        wrong,
        replace(&revision, false),
        replace(&json!("0".repeat(64)), true),
    ] {
        assert_eq!(
            invoke_ipc(&main, command, invalid).unwrap_err(),
            crate::app::permission_settings::CHANGED
        );
    }
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    let changed = original.replace("private-command", "private-replacement");
    std::fs::write(path, &changed).unwrap();
    assert_eq!(
        invoke_ipc(&main, command, valid).unwrap_err(),
        crate::app::permission_settings::CHANGED
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), changed);
    let fresh = refresh()["permission_revision"].clone();
    assert_ne!(fresh, revision);
    let args = replace(&fresh, true);
    let after = invoke_ipc(&main, command, args.clone()).unwrap();
    assert_ne!(after["permission_revision"], fresh);
    assert!(invoke_ipc(&main, command, args).is_err());
    let saved = std::fs::read_to_string(path).unwrap();
    assert!(
        saved.contains("# Local settings") && saved.contains("read = 'deny' # keep the comment")
    );
    let table = saved.parse::<toml::Table>().unwrap();
    assert_eq!(table["permissions"]["shell"].as_str(), Some("ask"));
    assert!(table["permissions"].get("bash").is_none());
    assert_eq!(host.bootstrap().await.unwrap().session.unwrap().id, chat);
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_settings_apply_add_and_remove_to_the_reviewed_global_file_only() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let workspace = workspace_key(&fixture.workspace);
    let path = &fixture.paths.global_config;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = "[permissions]\nbash = 'ask'\nedit = 'deny' # unchanged\n";
    std::fs::write(path, original).unwrap();
    let project = fixture.read_workspace_file("opencode.toml");
    let (host, _) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let detached = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let refresh = || invoke_ipc(&main, "get_settings_overview", json!({})).unwrap();
    let rule = |receipt: &Value| {
        json!({"request":{
            "workspace_path":workspace,"revision":receipt["permission_revision"],
            "action":"shell","effect":"allow","pattern":"git status*"
        }})
    };
    let add = "add_permission_rule_here";
    let remove = "remove_permission_rule_here";
    let args = rule(&refresh());
    for command in [add, remove] {
        assert_eq!(
            invoke_ipc(&detached, command, args.clone()).unwrap_err(),
            "This command is unavailable from this window."
        );
        let mut extra = args.clone();
        extra["request"]["replace_patterns"] = json!(true);
        assert!(invoke_ipc(&main, command, extra).is_err());
    }
    let changed = original.replace("'deny'", "'ask'");
    std::fs::write(path, &changed).unwrap();
    assert!(invoke_ipc(&main, add, args).is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), changed);
    let current = refresh();
    let amended = format!("# kept since the review\n{changed}");
    std::fs::write(path, &amended).unwrap();
    let updated = invoke_ipc(&main, add, rule(&current)).unwrap();
    let saved = std::fs::read_to_string(path).unwrap();
    assert!(saved.starts_with("# kept since the review\n"));
    assert!(saved.contains("edit = 'ask' # unchanged"));
    let table = saved.parse::<toml::Table>().unwrap();
    assert!(table["permissions"].get("bash").is_none());
    assert_eq!(table["permissions"]["shell"]["*"].as_str(), Some("ask"));
    assert_eq!(
        table["permissions"]["shell"]["git status*"].as_str(),
        Some("allow")
    );
    assert_ne!(
        updated["permission_revision"],
        current["permission_revision"]
    );
    assert!(invoke_ipc(&main, remove, rule(&current)).is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), saved);
    let after = invoke_ipc(&main, remove, rule(&updated)).unwrap();
    assert_ne!(after["permission_revision"], updated["permission_revision"]);
    assert!(invoke_ipc(&main, add, rule(&updated)).is_err());
    let final_config = std::fs::read_to_string(path)
        .unwrap()
        .parse::<toml::Table>()
        .unwrap();
    assert_eq!(
        final_config["permissions"]["shell"]
            .as_table()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        final_config["permissions"]["shell"]["*"].as_str(),
        Some("ask")
    );
    assert_eq!(fixture.read_workspace_file("opencode.toml"), project);
    assert_eq!(provider.request_count(), 0);
    host.shutdown().await;
    provider.shutdown().await;
}
