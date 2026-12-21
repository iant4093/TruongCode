use super::*;
use crate::worktrees::DraftCheckout;
use opencode_core::background_shells::{
    BackgroundShells, ShellCompletion, ShellEntry, ShellStatus,
};

fn checkout_fixture(provider: &MockProvider) -> (WorkspaceFixture, String) {
    let fixture = WorkspaceFixture::new(&provider.base_url);
    init_git_workspace(&fixture.workspace);
    let linked = fixture._root.path().join("linked checkout");
    t68_git(
        &fixture.workspace,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            linked.to_str().unwrap(),
        ],
    );
    let path = workspace_key(&linked);
    (fixture, path)
}

async fn pair(app: &AppRuntime, main: &str, linked: &str) -> (DraftCheckout, DraftCheckout) {
    let source = app.draft_checkout(main).await.unwrap();
    app.open_workspace(linked).await.unwrap();
    let target = app.draft_checkout(linked).await.unwrap();
    app.open_workspace(main).await.unwrap();
    (source, target)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_draft_ipc_binds_both_owners_and_never_creates_a_session() {
    let provider = MockProvider::start(vec![]).await;
    let (fixture, linked) = checkout_fixture(&provider);
    let main = workspace_key(&fixture.workspace);
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(shell.handle().clone()));
    let app = AppRuntime::start(fixture.options(), sink).await;
    shell.manage(Arc::clone(&app));
    let window = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    let identify = |path: &str| {
        invoke_ipc(
            &window,
            "draft_checkout",
            json!({"expectedWorkspace": path}),
        )
    };
    let restore = |source: &Value, target: &Value| {
        invoke_ipc(
            &window,
            "restore_draft_checkout",
            json!({ "source": source, "target": target }),
        )
    };
    assert!(identify(&linked).is_err());
    assert!(invoke_ipc(&window, "draft_checkout", json!({})).is_err());
    let source = identify(&main).unwrap();
    app.open_workspace(&linked).await.unwrap();
    let target = identify(&linked).unwrap();
    assert_eq!(source["project_id"], target["project_id"]);
    assert_ne!(source["checkout_id"], target["checkout_id"]);
    assert!(restore(&source, &target).is_err());
    assert!(restore(&target, &target).is_err());
    app.open_workspace(&main).await.unwrap();
    for key in ["repo_root", "path", "project_id", "checkout_id"] {
        let mut altered = target.clone();
        altered[key] = json!("changed");
        assert!(restore(&source, &altered).is_err());
        altered = source.clone();
        altered[key] = json!("changed");
        assert!(restore(&altered, &target).is_err());
    }
    // Branch tips advance normally without replacing the checkout.
    std::fs::write(Path::new(&linked).join("tracked.txt"), "update").unwrap();
    t68_commit(Path::new(&linked), "advance head");
    let result = restore(&source, &target).unwrap();
    assert_eq!(result["workspace_path"], linked);
    assert_eq!(result["session"], Value::Null);
    assert!(app.list_sessions().await.unwrap().is_empty());
    assert_eq!(restore(&target, &source).unwrap()["workspace_path"], main);
    assert!(app.list_sessions().await.unwrap().is_empty());
    let current = app.new_session().await.unwrap().session;
    assert!(restore(&source, &target).is_err());
    assert_eq!(
        app.bootstrap().await.unwrap().session.unwrap().id,
        current.id
    );
    assert_eq!(provider.request_count(), 0);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_draft_rejects_subfolders_moved_and_replaced_checkouts_even_at_the_same_head() {
    let provider = MockProvider::start(vec![]).await;
    let (fixture, linked) = checkout_fixture(&provider);
    let main = workspace_key(&fixture.workspace);
    let (app, _) = start_runtime(&fixture).await;
    let (source, target) = pair(&app, &main, &linked).await;
    let nested = fixture.workspace.join("nested");
    std::fs::create_dir(&nested).unwrap();
    let sub = workspace_key(&nested);
    app.open_workspace(&sub).await.unwrap();
    assert!(app.draft_checkout(&sub).await.is_err());
    assert!(app
        .restore_draft_checkout(source.clone(), target.clone())
        .await
        .is_err());
    app.open_workspace(&main).await.unwrap();
    // A valid pointer to the same Git admin path still belongs to a new
    // checkout when the marker itself has been replaced.
    let marker = Path::new(&linked).join(".git");
    let original = fixture._root.path().join("marker");
    std::fs::rename(&marker, &original).unwrap();
    std::fs::write(&marker, std::fs::read(&original).unwrap()).unwrap();
    assert!(app
        .restore_draft_checkout(source.clone(), target.clone())
        .await
        .is_err());
    std::fs::remove_file(&marker).unwrap();
    std::fs::rename(&original, &marker).unwrap();
    let moved = fixture._root.path().join("moved");
    t68_git(
        &fixture.workspace,
        &["worktree", "move", &linked, moved.to_str().unwrap()],
    );
    assert!(app
        .restore_draft_checkout(source.clone(), target.clone())
        .await
        .is_err());
    t68_git(
        &fixture.workspace,
        &["worktree", "remove", moved.to_str().unwrap()],
    );
    assert!(app
        .restore_draft_checkout(source.clone(), target.clone())
        .await
        .is_err());
    t68_git(
        &fixture.workspace,
        &["worktree", "add", "-q", &linked, "linked"],
    );
    assert!(app
        .restore_draft_checkout(source.clone(), target.clone())
        .await
        .is_err());
    assert_eq!(app.bootstrap().await.unwrap().workspace_path, main);
    app.open_workspace(&linked).await.unwrap();
    assert_ne!(
        app.draft_checkout(&linked).await.unwrap().checkout_id,
        target.checkout_id
    );
    assert!(app.restore_draft_checkout(target, source).await.is_err());
    assert_eq!(app.bootstrap().await.unwrap().workspace_path, linked);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_draft_refuses_running_turns_and_live_shells_without_cancelling_them() {
    let (reply, release) = ScriptedTurn::gated(text_turn("done"));
    let provider = MockProvider::start(vec![reply]).await;
    let (fixture, linked) = checkout_fixture(&provider);
    let main = workspace_key(&fixture.workspace);
    let (app, sink) = start_runtime(&fixture).await;
    let (source, target) = pair(&app, &main, &linked).await;
    let id = app.new_session().await.unwrap().session.id;
    app.send_prompt("check").await.unwrap();
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    app.begin_new_thread().await.unwrap();
    assert!(app
        .restore_draft_checkout(source.clone(), target.clone())
        .await
        .is_err());
    assert_eq!(app.running_turns_debug().await[0].0, id);
    release.send(()).unwrap();
    assert!(matches!(
        wait_for_turn_finished(&sink, id, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    wait_until_idle(&app, EVENT_TIMEOUT).await;
    let registry = BackgroundShells::global();
    let cwd = app.active_workspace_root().await.unwrap();
    let pending = registry.claim_workdir(&cwd).unwrap();
    assert!(app
        .restore_draft_checkout(source.clone(), target.clone())
        .await
        .is_err());
    drop(pending);
    let entry = Arc::new(ShellEntry::new(id, &cwd, "private-command", None));
    registry.register(entry.clone()).unwrap();
    assert!(app
        .restore_draft_checkout(source.clone(), target.clone())
        .await
        .is_err());
    assert_eq!(entry.kill_reason(), None);
    entry.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(0),
        signal: None,
        completed_at: entry.started_at() + 1,
    });
    app.restore_draft_checkout(source, target).await.unwrap();
    assert_eq!(registry.len(id), 1);
    registry.remove_finished(id);
    app.shutdown().await;
    provider.shutdown().await;
}
