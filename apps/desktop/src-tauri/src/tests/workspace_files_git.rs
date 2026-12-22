use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_files_git_status_requires_the_displayed_listing_and_current_policy() {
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
