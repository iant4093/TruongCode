use super::*;
use opencode_core::background_shells::{
    BackgroundShells, ShellCompletion, ShellEntry, ShellStatus,
};

// Seed history before subscribing the job to completion events. Finishing
// a *new* job schedules auto-resume, so that chat is not idle yet.
fn saved_job(id: Uuid, directory: &str, claimed: bool) -> Arc<ShellEntry> {
    let completed = Arc::new(ShellEntry::new(
        id,
        PathBuf::from(directory),
        "finished",
        None,
    ));
    completed.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(0),
        signal: None,
        completed_at: opencode_core::now_millis(),
    });
    if claimed {
        assert!(completed.claim_notice());
    }
    BackgroundShells::global()
        .register(completed.clone())
        .unwrap();
    completed
}

fn action(target: Uuid) -> ScriptedTurn {
    tool(json!({"action":"move","session_id":target,"name":"review"}))
}

async fn begin(
    app: &AppRuntime,
    provider: &MockProvider,
    sink: &RecordingSink,
    target: Uuid,
) -> PermissionRequest {
    let source = app.new_session().await.unwrap().session.id;
    app.rename_session("Move another chat").await.unwrap();
    script(provider, vec![action(target), answer()]);
    app.send_prompt("Move the idle chat to review")
        .await
        .unwrap();
    approval(sink, source).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_move_is_desktop_only_preserves_display_and_moves_the_exact_family_once() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = enabled(&provider);
    std::fs::write(&fixture.paths.global_config,"session_control=true\n[permissions]\nsubagent='allow'\nedit='allow'\nshell='allow'\nread='allow'\n").unwrap();
    init_git_workspace(&fixture.workspace);
    let (app, sink) = start_runtime(&fixture).await;
    let tree = app.create_worktree("review", None).await.unwrap().worktree;
    let key = workspace_key(&fixture.workspace);
    let target = create_history_session(&fixture, &key, "Private title");
    let child = create_history_child(&fixture, &key, "Private worker", target);
    let grandchild = create_history_child(&fixture, &key, "Nested worker", child);
    let sibling = create_history_session(&fixture, &key, "Stay here");
    let db = repo(&fixture);
    let old = db.get_session(target).unwrap().unwrap();
    assert!(db.set_manual_directory(target, &key, "src").unwrap());
    db.set_session_effort(&old, "build", TEST_MODEL, None)
        .unwrap();
    for id in [target, child, grandchild, sibling] {
        add_snapshot_row(&fixture, id, "old", 123);
    }
    let untouched = db.review_session_move(sibling).unwrap();
    let completed = saved_job(child, &key, true);
    assert_eq!(BackgroundShells::global().pending_notice_count(child), 0);
    assert_eq!(BackgroundShells::global().len(child), 1);
    let request = begin(&app, &provider, &sink, target).await;
    let source = request.session_id;
    assert_eq!(request.target, format!("session://move/{target}/review"));
    let expected=format!("Workspace {key}\nMove chat {target}\nTitle Private title\nRequested by {source}\nWorktree review\nRepository {key}\nBranch truongcode/review\nDestination {}\nCommit {}\nChild chats 2\nChild {child} · Private worker\nChild {grandchild} · Nested worker\nUndo snapshots 3\nMessages and models stay with these chats. The move clears saved goals. Their old undo, redo, working directories, effort overrides, worker names and completed shell logs will be cleared. No files will move. Your open chat stays here.",tree.path,tree.head.as_deref().unwrap());
    assert_eq!(request.description.as_deref(), Some(expected.as_str()));
    let review = db.review_session_move(target).unwrap();
    let remote = crate::remote::RemoteBackend::reply_permission(
        &*app,
        request.id.to_string(),
        PermissionDecision::Allow,
    )
    .await
    .unwrap_err();
    assert!(remote.contains("desktop"));
    assert!(app
        .pending_permissions()
        .await
        .iter()
        .any(|req| req.id == request.id));
    assert_eq!(db.review_session_move(target).unwrap(), review);
    allow(&app, &request).await;
    wait_for_turn_finished(&sink, source, EVENT_TIMEOUT).await;
    let view = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(view.session.unwrap().id, source);
    assert_eq!(view.workspace_path, key);
    for id in [target, child, grandchild] {
        let row = db.get_session(id).unwrap().unwrap();
        assert_eq!(row.workspace_path, tree.path, "{:?}", sink.events());
        assert!(db.list_snapshots(id).unwrap().is_empty());
    }
    let moved = db.get_session(target).unwrap().unwrap();
    assert_eq!(moved.model_id, old.model_id);
    assert_eq!(moved.title, old.title);
    assert_eq!(db.session_directory(target, &tree.path).unwrap(), None);
    assert_eq!(
        db.session_effort(&moved, "build", TEST_MODEL).unwrap(),
        None
    );
    assert_eq!(db.review_session_move(sibling).unwrap(), untouched);
    assert!(BackgroundShells::global().is_empty(child));
    assert_eq!(completed.kill_reason(), None);
    assert!(sink.events().iter().any(|event|matches!(event,AgentEvent::SessionUpdated{session_id,title:None,updated_at} if *session_id==target && *updated_at==moved.updated_at)));
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    assert!(requests[1].contains("No files were moved."));
    for text in [
        &tree.path,
        "Private title",
        "Private worker",
        "Nested worker",
        &child.to_string(),
        &grandchild.to_string(),
    ] {
        assert!(!requests[1].contains(text));
    }
    assert!(!app
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_stale_or_busy_move_leaves_sessions_and_undo_untouched() {
    for change in [
        "deny", "cancel", "disabled", "effort", "child", "claim", "head", "job", "late_log",
        "archive", "title", "display",
    ] {
        let provider = MockProvider::start(vec![]).await;
        let fixture = enabled(&provider);
        init_git_workspace(&fixture.workspace);
        let (app, sink) = start_runtime(&fixture).await;
        let tree = app.create_worktree("review", None).await.unwrap().worktree;
        let key = workspace_key(&fixture.workspace);
        let target = create_history_session(&fixture, &key, "Still here");
        let child = create_history_child(&fixture, &key, "Worker", target);
        add_snapshot_row(&fixture, child, "old", 123);
        let request = begin(&app, &provider, &sink, target).await;
        let db = repo(&fixture);
        let mut claim = None;
        let mut job = None;
        match change {
            "deny" => assert!(app
                .reply_permission(&request.id.to_string(), PermissionDecision::Deny)
                .await
                .unwrap()),
            "cancel" => assert!(app.cancel_turn().await.unwrap()),
            _ => {
                match change {
                    "disabled" => {
                        std::fs::write(&fixture.paths.global_config, "session_control=false\n")
                            .unwrap()
                    }
                    "effort" => db
                        .set_session_effort(
                            &db.get_session(target).unwrap().unwrap(),
                            "build",
                            TEST_MODEL,
                            None,
                        )
                        .unwrap(),
                    "child" => {
                        create_history_child(&fixture, &key, "New worker", child);
                    }
                    "claim" => {
                        claim = Some(
                            BackgroundShells::global()
                                .reserve_worktree_removal(Path::new(&tree.path))
                                .unwrap(),
                        )
                    }
                    "head" => assert!(std::process::Command::new("git")
                        .current_dir(&tree.path)
                        .args([
                            "-c",
                            "user.name=TC Test",
                            "-c",
                            "user.email=tc@example.test",
                            "commit",
                            "--allow-empty",
                            "-qm",
                            "changed"
                        ])
                        .status()
                        .unwrap()
                        .success()),
                    "job" => {
                        let running =
                            Arc::new(ShellEntry::new(child, PathBuf::from(&key), "busy", None));
                        BackgroundShells::global()
                            .register(running.clone())
                            .unwrap();
                        job = Some(running);
                    }
                    "late_log" => job = Some(saved_job(child, &key, true)),
                    "archive" => db.set_session_archived(target, true).unwrap(),
                    "title" => {
                        db.update_session_title(target, "Different chat").unwrap();
                    }
                    "display" => {
                        app.load_session(&target.to_string()).await.unwrap();
                    }
                    _ => unreachable!(),
                }
                allow(&app, &request).await;
            }
        }
        wait_for_turn_finished(&sink, request.session_id, EVENT_TIMEOUT).await;
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        assert_eq!(
            db.get_session(target).unwrap().unwrap().workspace_path,
            key,
            "{change}"
        );
        assert_eq!(
            db.get_session(child).unwrap().unwrap().workspace_path,
            key,
            "{change}"
        );
        assert_eq!(db.list_snapshots(child).unwrap().len(), 1, "{change}");
        if let Some(job) = job {
            assert_eq!(job.kill_reason(), None);
            assert_eq!(BackgroundShells::global().len(child), 1);
            if job.status().is_running() {
                job.claim_notice();
                job.finish(ShellCompletion {
                    status: ShellStatus::Killed,
                    exit_code: None,
                    signal: None,
                    completed_at: opencode_core::now_millis(),
                });
            }
            BackgroundShells::global().remove_finished(child);
        }
        drop(claim);
        app.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_inaccessible_or_oversized_family_never_reaches_approval() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = enabled(&provider);
    init_git_workspace(&fixture.workspace);
    let (app, sink) = start_runtime(&fixture).await;
    let tree = app.create_worktree("review", None).await.unwrap().worktree;
    let key = workspace_key(&fixture.workspace);
    let db = repo(&fixture);
    let target = create_history_session(&fixture, &key, "Family");
    let child = create_history_child(&fixture, &key, "Worker", target);
    let archived = create_history_session(&fixture, &key, "Archived");
    db.set_session_archived(archived, true).unwrap();
    let foreign = create_history_session(&fixture, &tree.path, "Foreign");
    let large = create_history_session(&fixture, &key, "Large");
    for i in 0..17 {
        create_history_child(&fixture, &key, &format!("Worker {i}"), large);
    }
    let malformed = create_history_session(&fixture, &key, "Private");
    create_history_child(&fixture, &key, "New\u{202e}title", malformed);
    let secret = create_history_session(&fixture, &key, "Private desktop-test-key");
    let pending = create_history_session(&fixture, &key, "Unclaimed completion");
    let notice = saved_job(pending, &key, false);
    let source = app.new_session().await.unwrap().session.id;
    app.rename_session("Validate move").await.unwrap();
    for action in [
        json!({"action":"move","session_id":child,"name":"review"}),
        json!({"action":"move","session_id":source,"name":"review"}),
        json!({"action":"move","session_id":archived,"name":"review"}),
        json!({"action":"move","session_id":foreign,"name":"review"}),
        json!({"action":"move","session_id":large,"name":"review"}),
        json!({"action":"move","session_id":pending,"name":"review"}),
        json!({"action":"move","session_id":malformed,"name":"review"}),
        json!({"action":"move","session_id":secret,"name":"review"}),
        json!({"action":"move","session_id":target,"name":"../review"}),
        json!({"action":"move","session_id":target,"name":"absent"}),
        json!({"action":"move","session_id":target,"name":"review","directory":tree.path}),
        json!({"action":"move","session_id":target,"name":"review","force":true}),
        json!({"action":"move","name":"review"}),
    ] {
        let start = sink.events().len();
        script(&provider, vec![tool(action.clone()), answer()]);
        app.send_prompt("Check move").await.unwrap();
        wait_for_turn_finished_from(&sink, source, start, EVENT_TIMEOUT).await;
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        assert!(
            !sink
                .events()
                .iter()
                .skip(start)
                .any(|event| matches!(event, AgentEvent::PermissionRequested { .. })),
            "{action}"
        );
        assert!(
            sink.events()
                .iter()
                .skip(start)
                .any(|event| matches!(event, AgentEvent::ToolCallCompleted { is_error: true, .. })),
            "{action}"
        );
    }
    assert_eq!(db.get_session(target).unwrap().unwrap().workspace_path, key);
    assert_eq!(BackgroundShells::global().pending_notice_count(pending), 1);
    assert!(notice.claim_notice());
    BackgroundShells::global().remove_finished(pending);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_send_reserves_an_idle_chat_against_move_until_cancelled() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = enabled(&provider);
    init_git_workspace(&fixture.workspace);
    let (app, sink) = start_runtime(&fixture).await;
    app.create_worktree("review", None).await.unwrap();
    let key = workspace_key(&fixture.workspace);
    let target = create_history_session(&fixture, &key, "Stay here");
    let sending = app.new_session().await.unwrap().session.id;
    app.rename_session("Send first").await.unwrap();
    let mover = app.new_session().await.unwrap().session.id;
    app.rename_session("Move next").await.unwrap();
    script(
        &provider,
        vec![
            tool(json!({"action":"prompt","session_id":target,"text":"Wait","queue":true})),
            action(target),
            answer(),
            answer(),
        ],
    );
    app.send_prompt_to_session(&sending.to_string(), "Ask to start a chat")
        .await
        .unwrap();
    let pending = approval(&sink, sending).await;
    app.send_prompt("Try to move it").await.unwrap();
    wait_for_turn_finished(&sink, mover, EVENT_TIMEOUT).await;
    assert!(!sink.events().iter().any(|event|matches!(event,AgentEvent::PermissionRequested{request} if request.session_id==mover)));
    assert!(app
        .reply_permission(&pending.id.to_string(), PermissionDecision::Deny)
        .await
        .unwrap());
    wait_for_turn_finished(&sink, sending, EVENT_TIMEOUT).await;
    let request = begin(&app, &provider, &sink, target).await;
    assert_eq!(request.target, format!("session://move/{target}/review"));
    assert!(app
        .reply_permission(&request.id.to_string(), PermissionDecision::Deny)
        .await
        .unwrap());
    wait_for_turn_finished(&sink, request.session_id, EVENT_TIMEOUT).await;
    assert_eq!(
        repo(&fixture)
            .get_session(target)
            .unwrap()
            .unwrap()
            .workspace_path,
        key
    );
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn move_refuses_permission_denies_before_displaying_private_details() {
    for rule in ["read", "edit", "shell", "subagent"] {
        let provider = MockProvider::start(vec![]).await;
        let fixture = enabled(&provider);
        std::fs::write(
            &fixture.paths.global_config,
            format!("session_control=true\n[permissions]\n{rule}='deny'\n"),
        )
        .unwrap();
        init_git_workspace(&fixture.workspace);
        let (app, sink) = start_runtime(&fixture).await;
        app.create_worktree("review", None).await.unwrap();
        let key = workspace_key(&fixture.workspace);
        let target = create_history_session(&fixture, &key, "Private");
        let source = app.new_session().await.unwrap().session.id;
        app.rename_session("Check policy").await.unwrap();
        script(&provider, vec![action(target), answer()]);
        app.send_prompt("Move this chat").await.unwrap();
        wait_for_turn_finished(&sink, source, EVENT_TIMEOUT).await;
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        assert!(
            !sink
                .events()
                .iter()
                .any(|event| matches!(event, AgentEvent::PermissionRequested { .. })),
            "{rule}"
        );
        assert!(
            sink.events()
                .iter()
                .any(|event| matches!(event, AgentEvent::ToolCallCompleted { is_error: true, .. })),
            "{rule}"
        );
        assert_eq!(
            repo(&fixture)
                .get_session(target)
                .unwrap()
                .unwrap()
                .workspace_path,
            key
        );
        app.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn largest_supported_family_keeps_each_child_snapshot_count_and_warning_visible() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = enabled(&provider);
    init_git_workspace(&fixture.workspace);
    let (app, sink) = start_runtime(&fixture).await;
    app.create_worktree("review", None).await.unwrap();
    let key = workspace_key(&fixture.workspace);
    let target = create_history_session(&fixture, &key, "");
    let mut children = Vec::new();
    for index in 0..16 {
        let title = format!("{index:02} {}", "界".repeat(117));
        let id = create_history_child(&fixture, &key, &title, target);
        add_snapshot_row(&fixture, id, "tree", 123);
        children.push((id, title));
    }
    let request = begin(&app, &provider, &sink, target).await;
    let preview = request.description.as_deref().unwrap();
    assert!(preview.contains("\nTitle (untitled)\n"));
    assert!(preview.contains("\nChild chats 16\n"));
    assert!(preview.len() > 4096);
    for (id, title) in children {
        assert!(preview.contains(&format!("\nChild {id} · {title}\n")));
    }
    assert!(preview.ends_with("\nUndo snapshots 16\nMessages and models stay with these chats. The move clears saved goals. Their old undo, redo, working directories, effort overrides, worker names and completed shell logs will be cleared. No files will move. Your open chat stays here."));
    assert!(app
        .reply_permission(&request.id.to_string(), PermissionDecision::Deny)
        .await
        .unwrap());
    wait_for_turn_finished(&sink, request.session_id, EVENT_TIMEOUT).await;
    app.shutdown().await;
    provider.shutdown().await;
}
