use super::*;

/// Fill in only the evidence returned by a real listing. Legacy fixtures
/// use HEAD, main at HEAD, or an invalid branch that must still be rejected.
pub(super) fn reviewed(webview: &WebviewWindow<MockRuntime>, mut args: Value) -> Value {
    let list = invoke_ipc(webview, "list_worktrees", json!({})).unwrap();
    let creation = &list["creation"];
    let id = creation["id"].as_str().unwrap();
    assert!(Uuid::parse_str(id).is_ok());
    assert_eq!(
        creation["head"],
        list["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["is_current"] == true)
            .unwrap()["head"]
    );
    args["creationId"] = creation["id"].clone();
    args["commit"] = creation["head"].clone();
    args
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_create_ipc_is_one_use_in_the_visible_main_window_and_binds_the_rendered_script() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    init_git_workspace(&fixture.workspace);
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(shell.handle().clone()));
    let app = AppRuntime::start(fixture.options(), sink).await;
    shell.manage(Arc::clone(&app));
    let main = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&shell, "secondary", Default::default())
        .build()
        .unwrap();
    let workspace = app.bootstrap().await.unwrap().workspace_path;
    let args = || json!({"expectedWorkspace": workspace,"name":"reviewed","base":"main"});
    let list = || invoke_ipc(&main, "list_worktrees", json!({})).unwrap();
    let first = list();
    assert_eq!(first, list());
    assert!(first.get("review_id").is_none());
    assert_eq!(
        first["creation"]["branches"],
        json!([["main", first["creation"]["head"]]])
    );
    let command = |body| invoke_ipc(&main, "create_worktree", body);
    let target = Path::new(first["worktrees_dir"].as_str().unwrap()).join("reviewed");
    assert!(command(args()).is_err());
    let stale = reviewed(&main, args());
    assert!(invoke_ipc(&other, "create_worktree", stale.clone()).is_err());
    assert_eq!(first, list());
    invoke_ipc(
        &main,
        "set_worktree_startup",
        json!({"script":"echo visible > reviewed.txt"}),
    )
    .unwrap();
    assert!(command(stale.clone()).is_err());
    assert!(!target.exists());
    let second = list();
    assert_ne!(first["creation"]["id"], second["creation"]["id"]);
    assert_eq!(second["creation"]["startup"], "echo visible > reviewed.txt");
    let mut wrong = reviewed(&main, args());
    wrong["commit"] = json!("0".repeat(40));
    assert!(command(wrong).is_err());
    assert!(!target.exists());
    let real = reviewed(&main, args());
    assert!(command(stale).is_err());
    let made = command(real.clone()).unwrap();
    assert_eq!(made["worktree"]["head"], second["creation"]["head"]);
    assert_eq!(made["startup"]["status"], "ok");
    assert_eq!(
        std::fs::read_to_string(target.join("reviewed.txt"))
            .unwrap()
            .trim(),
        "visible"
    );
    let mut replay = real;
    replay["name"] = json!("another");
    assert!(command(replay).is_err());
    assert!(!target.with_file_name("another").exists());
    assert_eq!(app.bootstrap().await.unwrap().workspace_path, workspace);
    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_create_invalidates_a_review_on_expiry_and_between_empty_threads() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    init_git_workspace(&fixture.workspace);
    let (app, _) = start_runtime(&fixture).await;
    let workspace = app.bootstrap().await.unwrap().workspace_path;
    for expire in [false, true] {
        let list = serde_json::to_value(app.reviewed_worktrees().await.unwrap()).unwrap();
        let id = Uuid::parse_str(list["creation"]["id"].as_str().unwrap()).unwrap();
        if expire {
            app.expire_creation_review().await;
        } else {
            app.begin_new_thread().await.unwrap();
        }
        assert!(app
            .create_worktree_for_workspace(
                &workspace,
                "stale",
                None,
                id,
                list["creation"]["head"].as_str().unwrap(),
                || true
            )
            .await
            .is_err());
        assert!(!Path::new(list["worktrees_dir"].as_str().unwrap())
            .join("stale")
            .exists());
    }
    app.shutdown().await;
}
