use super::*;

fn request_remove() -> ScriptedTurn {
    tool(json!({"action":"worktree_remove","name":"retire"}))
}

async fn begin_removal(
    app: &AppRuntime,
    provider: &MockProvider,
    sink: &RecordingSink,
) -> PermissionRequest {
    let id = app.new_session().await.unwrap().session.id;
    app.rename_session("Remove checkout").await.unwrap();
    script(provider, vec![request_remove(), answer()]);
    app.send_prompt("Remove the clean checkout").await.unwrap();
    approval(sink, id).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exact_review_removes_only_the_checkout_keeps_branch_and_never_sends_paths() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = enabled(&provider);
    std::fs::write(&fixture.paths.global_config,"session_control=true\n[permissions]\nsubagent='allow'\nedit='allow'\nshell='allow'\nread='allow'\n").unwrap();
    init_git_workspace(&fixture.workspace);
    let (app, sink) = start_runtime(&fixture).await;
    let created = app.create_worktree("retire", None).await.unwrap().worktree;
    let before = app.list_worktrees().await.unwrap();
    let root = Path::new(&created.path);
    let request = begin_removal(&app, &provider, &sink).await;
    assert_eq!(request.target, "session://worktree_remove/retire");
    let preview=format!("Workspace {}\nRemove managed worktree retire\nRepository {}\nBranch truongcode/retire\nDestination {}\nCommit {}\nOnly this clean checkout will be removed. The branch and commits will be kept. This cannot be undone.",
        workspace_key(&fixture.workspace),before.repo_root,created.path,created.head.as_deref().unwrap());
    assert_eq!(request.description.as_deref(), Some(preview.as_str()));
    assert!(root.join("opencode.toml").exists());
    allow(&app, &request).await;
    wait_for_turn_finished(&sink, request.session_id, EVENT_TIMEOUT).await;
    let view = wait_until_idle(&app, EVENT_TIMEOUT).await;
    assert_eq!(view.session.unwrap().id, request.session_id);
    assert_eq!(view.workspace_path, before.repo_root);
    assert!(!root.exists(), "{:?}", sink.events());
    let after = app.list_worktrees().await.unwrap();
    assert_eq!(after.worktrees.len(), 1);
    assert_eq!(after.branches, before.branches);
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    assert!(requests[1].contains("Its branch and commits were kept."));
    assert!(!requests[1].contains(&before.worktrees_dir));
    assert!(!requests[1].contains(&created.path));
    assert!(!requests[1].contains("Destination "));
    assert!(!app
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refusal_cancellation_changed_settings_session_job_or_dirty_data_revoke_removal() {
    for change in ["deny", "cancel", "disabled", "saved", "pending", "edited"] {
        let provider = MockProvider::start(vec![]).await;
        let fixture = enabled(&provider);
        init_git_workspace(&fixture.workspace);
        let (app, sink) = start_runtime(&fixture).await;
        let tree = app.create_worktree("retire", None).await.unwrap().worktree;
        let root = Path::new(&tree.path);
        let request = begin_removal(&app, &provider, &sink).await;
        let mut claim = None;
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
                    "saved" => {
                        create_history_session(
                            &fixture,
                            &format!("{}/nested", tree.path),
                            "new chat",
                        );
                    }
                    "pending" => {
                        claim = Some(
                            opencode_core::background_shells::BackgroundShells::global()
                                .claim_workdir(&root.join("nested"))
                                .unwrap(),
                        )
                    }
                    _ => std::fs::write(root.join(".private"), "keep").unwrap(),
                }
                allow(&app, &request).await;
            }
        }
        wait_until_idle(&app, EVENT_TIMEOUT).await;
        assert!(root.join("opencode.toml").is_file(), "{change}");
        if change == "edited" {
            assert_eq!(
                std::fs::read_to_string(root.join(".private")).unwrap(),
                "keep"
            );
        }
        assert!(app
            .list_worktrees()
            .await
            .unwrap()
            .branches
            .contains(&"truongcode/retire".to_owned()));
        drop(claim);
        app.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn policy_and_unknown_parameters_cannot_bypass_checkout_review() {
    for rule in ["edit", "read", "shell", "subagent", "saved"] {
        let provider = MockProvider::start(vec![]).await;
        let fixture = enabled(&provider);
        if rule != "saved" {
            std::fs::write(
                &fixture.paths.global_config,
                format!("session_control=true\n[permissions]\n{rule}='deny'\n"),
            )
            .unwrap();
        }
        init_git_workspace(&fixture.workspace);
        let (app, sink) = start_runtime(&fixture).await;
        let path = app
            .create_worktree("retire", None)
            .await
            .unwrap()
            .worktree
            .path;
        if rule == "saved" {
            let id = create_history_session(&fixture, &path, "Archived");
            repo(&fixture).set_session_archived(id, true).unwrap();
        }
        let source = app.new_session().await.unwrap().session.id;
        app.rename_session("Review").await.unwrap();
        script(&provider, vec![request_remove(), answer()]);
        app.send_prompt("Remove").await.unwrap();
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
        assert!(Path::new(&path).join("opencode.toml").is_file());
        app.shutdown().await;
        provider.shutdown().await;
    }
}
