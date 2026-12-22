use super::*;

// The status service intentionally refuses overlapping work rather than queueing.
static STATUS_TEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_files_git_status_requires_the_displayed_listing_and_current_policy() {
    let _serial = STATUS_TEST.lock().await;
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("alpha.txt", "before");
    fixture.write_workspace_file("beta.txt", "before");
    fixture.write_workspace_file(".gitignore", "ignored-private\n");
    write_custom_agent(&fixture, "coach", "---\nmode: primary\n---\nCoach");
    init_git_workspace(&fixture.workspace);
    fixture.write_workspace_file("alpha.txt", "after, not sent to Files");
    fixture.write_workspace_file("beta.txt", "staged");
    t68_git(&fixture.workspace, &["add", "--", "beta.txt"]);
    fixture.write_workspace_file("gamma.txt", "new");
    fixture.write_workspace_file(".hidden-private", "hidden");
    fixture.write_workspace_file("ignored-private", "ignored");
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("test Tauri");
    let (runtime, _) = start_runtime(&fixture).await;
    let workspace = runtime.snapshot().await.expect("snapshot").workspace_path;
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("test window");
    let list = |args| invoke_ipc(&webview, "list_workspace_tree", args);
    let ordinary = list(json!({"limit": 100})).expect("old client");
    assert!(ordinary.get("git_ticket").is_none());
    assert!(ordinary.get("git_status").is_none());
    let initial = list(json!({"expectedWorkspace":workspace})).expect("plain listing");
    assert!(initial.get("git_status").is_none());
    let ticket = initial["git_ticket"].as_str().expect("opaque owner");
    assert!(list(json!({"statusTicket":ticket})).is_err());
    assert!(list(json!({"statusTicket":ticket, "expectedWorkspace":"wrong"})).is_err());
    let request = |limit| {
        list(json!({"expectedWorkspace":workspace, "statusTicket":ticket, "limit":limit}))
            .expect("status request")
    };
    let checked = request(2000);
    assert_eq!(checked["git_ticket"], ticket);
    assert_eq!(
        checked["git_status"],
        json!({
            "partial":false, "changes":[[0," M"],[1,"M "],[2,"??"]]
        })
    );
    let text = checked.to_string();
    for private in [
        "hidden-private",
        "ignored-private",
        "not sent to Files",
        "stderr",
        ".git/",
    ] {
        assert!(!text.contains(private));
    }
    let capped = request(1);
    assert_eq!(capped["files"].as_array().expect("rows").len(), 1);
    // The bounded walk sorts its selected subset, which may not contain
    // the first path from an uncapped walk. All indices must be local.
    let expected = match capped["files"][0]["path"].as_str().expect("listed path") {
        "alpha.txt" => json!([[0, " M"]]),
        "beta.txt" => json!([[0, "M "]]),
        "gamma.txt" => json!([[0, "??"]]),
        "opencode.toml" => json!([]),
        _ => panic!("unexpected path in limited listing"),
    };
    assert_eq!(capped["git_status"]["changes"], expected);
    assert_eq!(capped["truncated"], true);

    let config = std::fs::read_to_string(&fixture.paths.project_config).expect("local config");
    for key in ["shell", "read", "glob"] {
        fixture.write_workspace_file(
            "opencode.toml",
            &format!("{config}\n[permissions]\n{key} = 'deny'\n"),
        );
        let denied = request(2000);
        assert!(
            denied.get("git_status").is_none(),
            "{key} denial must apply immediately"
        );
        assert_eq!(denied["files"], initial["files"]);
    }
    fixture.write_workspace_file("opencode.toml", &config);
    assert!(request(2000).get("git_status").is_some());

    runtime.new_session().await.expect("create chat");
    assert!(request(2000).get("git_status").is_none());
    let chat = list(json!({"expectedWorkspace":workspace})).expect("new chat");
    let chat_args = json!({"expectedWorkspace":workspace,"statusTicket":chat["git_ticket"]});
    assert!(list(chat_args.clone())
        .expect("current chat")
        .get("git_status")
        .is_some());
    runtime.set_agent("coach").await.expect("change agent");
    assert!(list(chat_args.clone())
        .expect("different agent")
        .get("git_status")
        .is_none());
    runtime.set_agent("build").await.expect("original agent");
    assert!(list(chat_args)
        .expect("retired ticket")
        .get("git_status")
        .is_none());

    let refreshed = list(json!({"expectedWorkspace":workspace})).expect("new owner");
    assert_ne!(refreshed["git_ticket"], ticket);
    assert!(request(2000).get("git_status").is_none());
    let current = refreshed["git_ticket"].as_str().expect("new ticket");
    let args = json!({"expectedWorkspace":workspace,"statusTicket":current});
    assert!(list(args.clone())
        .expect("bound request")
        .get("git_status")
        .is_some());
    std::fs::rename(
        fixture.workspace.join(".git"),
        fixture.workspace.join(".old-git"),
    )
    .expect("retire metadata");
    t68_git(&fixture.workspace, &["init", "-q", "-b", "new"]);
    let replaced = list(args.clone()).expect("new checkout");
    assert!(replaced.get("git_status").is_none());

    let other = fixture.add_workspace("new-project");
    runtime
        .open_workspace(&other.to_string_lossy())
        .await
        .expect("switch project");
    assert!(list(args.clone()).is_err());
    runtime
        .open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .expect("switch back");
    assert!(list(args)
        .expect("stale runtime")
        .get("git_status")
        .is_none());
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_files_git_managed_requires_an_inventory_and_both_policies() {
    let _serial = STATUS_TEST.lock().await;
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("one.txt", "before");
    fixture.write_workspace_file("two.txt", "before");
    init_git_workspace(&fixture.workspace);
    let (runtime, _) = start_runtime(&fixture).await;
    let linked = runtime
        .create_worktree("linked-watch", Some("main"))
        .await
        .expect("create")
        .worktree;
    runtime.list_worktrees().await.expect("primary inventory");
    let active = runtime.open_workspace(&linked.path).await.expect("switch");
    assert_eq!(active.workspace_path, linked.path);
    let linked_root = Path::new(&linked.path);
    let primary_config = &fixture.paths.project_config;
    let current_config = linked_root.join("opencode.toml");
    let primary = std::fs::read_to_string(primary_config).expect("main settings");
    let current = std::fs::read_to_string(&current_config).expect("worktree settings");
    fixture.write_workspace_file("two.txt", "changed only in main");
    std::fs::write(linked_root.join("one.txt"), "changed in active checkout").expect("change");
    let service = &runtime;
    let workspace = &linked.path;
    let list = |ticket: Option<uuid::Uuid>| async move {
        let key = ticket.map(|ticket| ticket.to_string());
        service
            .list_workspace_tree(Some(2000), Some(workspace), key.as_deref())
            .await
            .expect("listing")
    };
    let plain = list(None).await;
    assert!(plain.git_status.is_none());
    assert!(plain.git_scope.is_none());
    let unavailable = list(plain.git_ticket).await;
    assert_eq!(json!(unavailable.git_scope), "refresh");
    assert!(unavailable.git_status.is_none());

    runtime.list_worktrees().await.expect("linked inventory");
    let previous = list(plain.git_ticket).await;
    assert!(
        previous.git_status.is_none(),
        "a direct-only ticket cannot gain shared access"
    );
    let reviewed = list(None).await;
    assert_eq!(json!(reviewed.git_scope), "managed");
    assert!(reviewed.git_status.is_none());
    let request = || list(reviewed.git_ticket);
    let result = request().await;
    let status = result.git_status.as_ref().expect("shared status");
    assert!(!status.partial);
    assert_eq!(status.changes.len(), 1);
    assert_eq!(result.files[status.changes[0].0].path, "one.txt");
    assert_eq!(status.changes[0].1, " M");
    let wire = json!(result).to_string();
    for secret in [
        linked.path.as_str(),
        ".git/",
        "truongcode/",
        "linked-watch",
        "changed in active",
    ] {
        assert!(!wire.contains(secret));
    }
    runtime.list_worktrees().await.expect("routine refresh");
    assert_eq!(request().await.git_status, result.git_status);
    for (config, original) in [(primary_config, &primary), (&current_config, &current)] {
        for action in ["shell", "read", "glob"] {
            std::fs::write(
                config,
                format!("{original}\n[permissions]\n{action} = 'deny'\n"),
            )
            .expect("deny");
            assert!(request().await.git_status.is_none());
        }
        std::fs::write(config, original).expect("restore");
        assert_eq!(request().await.git_status, result.git_status);
    }

    let marker = linked_root.join(".git");
    let original = linked_root.join(".original-marker");
    std::fs::rename(&marker, &original).expect("hold active marker");
    std::fs::copy(&original, &marker).expect("replace with the same path");
    assert!(request().await.git_status.is_none(), "replacement marker");
    std::fs::remove_file(&marker).expect("remove replacement");
    std::fs::rename(&original, &marker).expect("restore active marker");
    assert_eq!(request().await.git_status, result.git_status);

    let admin = fixture.workspace.join(".git/worktrees/linked-watch");
    let old = fixture.workspace.join(".git/worktrees/retired");
    std::fs::rename(&admin, &old).expect("replace admin directory");
    std::fs::create_dir(&admin).expect("replacement");
    for name in ["HEAD", "index", "gitdir", "commondir"] {
        std::fs::copy(old.join(name), admin.join(name)).expect("same metadata in replacement");
    }
    assert!(
        request().await.git_status.is_none(),
        "replaced metadata identity"
    );
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
}
