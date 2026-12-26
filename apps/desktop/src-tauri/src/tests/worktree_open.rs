use super::*;
use crate::app::worktree_open::CHANGED;

fn fixture(provider: &MockProvider) -> (WorkspaceFixture, String, String) {
    let f = WorkspaceFixture::new(&provider.base_url);
    let sub = f.workspace.join("nested");
    std::fs::create_dir(&sub).unwrap();
    write_project_config(&sub);
    init_git_workspace(&f.workspace);
    let linked = f._root.path().join("linked checkout");
    t68_git(
        &f.workspace,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            linked.to_str().unwrap(),
        ],
    );
    let main = workspace_key(&f.workspace);
    (f, main, workspace_key(&linked))
}

async fn receipt(app: &AppRuntime) -> Uuid {
    app.reviewed_worktrees().await.unwrap().review_id.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_open_ipc_requires_the_main_window_and_a_single_review() {
    let provider = MockProvider::start(vec![]).await;
    let (f, main, linked) = fixture(&provider);
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(shell.handle().clone()));
    let app = AppRuntime::start(f.options(), sink).await;
    shell.manage(Arc::clone(&app));
    let window = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&shell, "secondary", Default::default())
        .build()
        .unwrap();
    let list = || invoke_ipc(&window, "list_worktrees", json!({})).unwrap();
    let preview = list();
    let id = preview["review_id"].as_str().unwrap();
    assert!(Uuid::parse_str(id).is_ok());
    assert_eq!(preview, list());
    assert!(preview.get("items").is_none());
    assert!(invoke_ipc(&other, "list_worktrees", json!({})).is_err());
    let args = json!({"expectedWorkspace": main, "path": linked, "reviewId": id});
    assert!(invoke_ipc(&other, "open_worktree", args.clone()).is_err());
    assert!(invoke_ipc(
        &window,
        "open_worktree",
        json!({"expectedWorkspace":main,"path":linked})
    )
    .is_err());
    let switched = invoke_ipc(&window, "open_worktree", args.clone()).unwrap();
    assert_eq!(switched["workspace_path"], linked);
    assert!(switched["session"].is_null());
    let next = list();
    assert_ne!(next["review_id"], id);
    let opened = invoke_ipc(
        &window,
        "open_worktree",
        json!({"expectedWorkspace": linked, "path": main, "reviewId": next["review_id"]}),
    )
    .unwrap();
    assert_eq!(opened["workspace_path"], main);
    assert_eq!(
        invoke_ipc(&window, "open_worktree", args).unwrap_err(),
        json!(CHANGED)
    );
    assert_eq!(app.bootstrap().await.unwrap().workspace_path, main);
    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_open_rejects_owner_changes_expiry_and_arbitrary_targets() {
    let provider = MockProvider::start(vec![]).await;
    let (f, main, linked) = fixture(&provider);
    let (app, _) = start_runtime(&f).await;
    let first = receipt(&app).await;
    app.begin_new_thread().await.unwrap();
    assert_eq!(
        app.open_worktree(&main, first, &linked, || true)
            .await
            .unwrap_err(),
        CHANGED
    );
    let draft = receipt(&app).await;
    let session = app.new_session().await.unwrap().session;
    assert_eq!(
        app.open_worktree(&main, draft, &linked, || true)
            .await
            .unwrap_err(),
        CHANGED
    );
    for (root, path) in [
        (&main, &main),
        (&linked, &linked),
        (&main, &format!("{linked}/nested")),
    ] {
        let ticket = receipt(&app).await;
        assert_eq!(
            app.open_worktree(root, ticket, path, || true)
                .await
                .unwrap_err(),
            CHANGED
        );
        assert_eq!(
            app.open_worktree(&main, ticket, &linked, || true)
                .await
                .unwrap_err(),
            CHANGED
        );
    }
    let expired = receipt(&app).await;
    app.expire_worktree_review().await;
    assert_eq!(
        app.open_worktree(&main, expired, &linked, || true)
            .await
            .unwrap_err(),
        CHANGED
    );
    let now = app.bootstrap().await.unwrap();
    assert_eq!(now.workspace_path, main);
    assert_eq!(now.session.unwrap().id, session.id);
    let old = receipt(&app).await;
    app.open_workspace(&main).await.unwrap();
    assert_eq!(
        app.open_worktree(&main, old, &linked, || true)
            .await
            .unwrap_err(),
        CHANGED
    );
    let sub = workspace_key(&f.workspace.join("nested"));
    app.open_workspace(&sub).await.unwrap();
    let token = receipt(&app).await;
    assert_eq!(
        app.open_worktree(&sub, token, &linked, || true)
            .await
            .unwrap()
            .workspace_path,
        linked
    );
    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_open_checks_branch_and_directory_even_after_an_identical_relist() {
    let provider = MockProvider::start(vec![]).await;
    let (f, main, linked) = fixture(&provider);
    let (app, _) = start_runtime(&f).await;
    let first = receipt(&app).await;
    t68_git(Path::new(&linked), &["checkout", "-q", "-b", "renamed"]);
    assert_eq!(
        app.open_worktree(&main, first, &linked, || true)
            .await
            .unwrap_err(),
        CHANGED
    );
    let before = receipt(&app).await;
    let marker = Path::new(&linked).join(".git");
    let original = f._root.path().join("marker");
    std::fs::rename(&marker, &original).unwrap();
    std::fs::copy(&original, &marker).unwrap();
    let after = receipt(&app).await;
    assert_ne!(before, after);
    assert_eq!(
        app.open_worktree(&main, before, &linked, || true)
            .await
            .unwrap_err(),
        CHANGED
    );
    std::fs::remove_file(&marker).unwrap();
    std::fs::rename(&original, &marker).unwrap();
    assert_eq!(
        app.open_worktree(&main, after, &linked, || true)
            .await
            .unwrap_err(),
        CHANGED
    );
    let old = receipt(&app).await;
    let moved = f._root.path().join("previous checkout");
    std::fs::rename(&linked, &moved).unwrap();
    std::fs::create_dir(&linked).unwrap();
    std::fs::copy(moved.join(".git"), &marker).unwrap();
    assert_eq!(
        app.open_worktree(&main, old, &linked, || true)
            .await
            .unwrap_err(),
        CHANGED
    );
    assert_eq!(app.bootstrap().await.unwrap().workspace_path, main);
    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_open_preserves_the_displayed_session_on_interruption_and_rechecks_after_build() {
    let provider = MockProvider::start(vec![]).await;
    let (f, main, linked) = fixture(&provider);
    let (app, _) = start_runtime(&f).await;
    let chat = app.new_session().await.unwrap().session;
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let token = receipt(&app).await;
    let error = app
        .open_worktree(&main, token, &linked, || {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2
        })
        .await
        .unwrap_err();
    assert_eq!(error, CHANGED);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    let active = app.bootstrap().await.unwrap();
    assert_eq!(active.workspace_path, main);
    assert_eq!(active.session.unwrap().id, chat.id);
    let new = receipt(&app).await;
    let opened = app
        .open_worktree(&main, new, &linked, || true)
        .await
        .unwrap();
    assert!(opened.session.is_none());
    assert_eq!(opened.workspace_path, linked);
    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_open_detects_a_replaced_marker_during_the_last_window_check() {
    let provider = MockProvider::start(vec![]).await;
    let (f, main, linked) = fixture(&provider);
    let (app, _) = start_runtime(&f).await;
    let token = receipt(&app).await;
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let result = app
        .open_worktree(&main, token, &linked, || {
            if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 2 {
                let marker = Path::new(&linked).join(".git");
                let copied = f._root.path().join("marker_original");
                std::fs::rename(&marker, &copied).unwrap();
                std::fs::copy(&copied, &marker).unwrap();
            }
            true
        })
        .await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert_eq!(result.unwrap_err(), CHANGED);
    assert_eq!(app.bootstrap().await.unwrap().workspace_path, main);
    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_open_never_cancels_a_turn_to_replace_the_active_window() {
    let (reply, release) = ScriptedTurn::gated(text_turn("done"));
    let provider = MockProvider::start(vec![reply]).await;
    let (f, main, linked) = fixture(&provider);
    let (app, sink) = start_runtime(&f).await;
    let chat = app.new_session().await.unwrap().session;
    app.send_prompt("stay here").await.unwrap();
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    let id = receipt(&app).await;
    assert!(app
        .open_worktree(&main, id, &linked, || true)
        .await
        .is_err());
    assert_eq!(app.running_turns_debug().await[0].0, chat.id);
    release.send(()).unwrap();
    assert!(matches!(
        wait_for_turn_finished(&sink, chat.id, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    assert_eq!(app.bootstrap().await.unwrap().workspace_path, main);
    app.shutdown().await;
}
