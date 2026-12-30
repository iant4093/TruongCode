use super::super::new_worktree::{git, init};
use super::*;
use crate::worktrees::worktree_base_dir;

async fn setup(args: Value, extra: &str) -> (TuiFixture, MockAnthropic, Host) {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse("review", "session_control", &args),
        text_sse("done"),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&format!("{ON}[permissions]\nsubagent='allow'\n{extra}"));
    let config = std::fs::read_to_string(fixture.workspace.join("opencode.toml")).unwrap();
    init(
        &fixture,
        &format!("{config}\n[worktree]\nstartup='echo unsafe > startup-ran'\n"),
    );
    fixture.write_workspace_file("tracked.txt", "dirty");
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "Checkouts".to_owned());
    submit_draft(&mut host, "inspect the managed checkout").await;
    (fixture, provider, host)
}

fn base(h: &Host) -> PathBuf {
    worktree_base_dir(
        &crate::runtime::canonicalize_workspace(&h.runtime.loaded.paths.data_dir).unwrap(),
        &h.runtime.workspace_root,
    )
}

async fn preview(host: &mut Host) -> String {
    request(host).await;
    request(host).await;
    super::super::excerpt::approval(host).await;
    let screen = paint(host, 156, 48);
    assert!(
        host.state.permission_view.unwrap().review_complete,
        "{screen}"
    );
    screen
}

// A rejected preflight never publishes a permission. Diagnose that at the
// actual event instead of idling until an unrelated file-review timeout.
// No prompt text, file name or provider output belongs in the diagnostic.
async fn removal_approval(host: &mut Host, case: &str) {
    request(host).await;
    request(host).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.state.pending_permission.is_none() {
            let event = host.events.recv().await.unwrap();
            match &event {
                AgentEvent::ToolCallCompleted { session_id, name, is_error, cancelled, .. }
                    if *session_id == host.session_id && name == "session_control" =>
                    panic!("{case}: removal completed before review (error={is_error}, cancelled={cancelled})"),
                AgentEvent::TurnFinished {session_id,reason,..} if *session_id == host.session_id =>
                    panic!("{case}: turn ended before removal review ({reason:?})"),
                _ => host.handle_agent_event(event),
            }
        }
    }).await.unwrap_or_else(|_| panic!("{case}: no removal approval or terminal event in five seconds"));
    let prompt = host.state.pending_permission.as_ref().unwrap();
    assert_eq!(prompt.request.session_id, host.session_id, "{case}");
    assert_eq!(
        prompt.request.target, "session://worktree_remove/scratch-branch",
        "{case}"
    );
    assert!(prompt.answered.is_none(), "{case}");
}

async fn finish(host: &mut Host) -> (bool, String) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let event = host.bg_rx.recv().await.unwrap();
            let turn = matches!(event, Background::Turn { .. });
            if let Background::Turn { result, .. } = &event {
                assert!(result.is_ok());
            }
            host.handle_background(event).await;
            if turn {
                break;
            }
        }
    })
    .await
    .unwrap();
    host.runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .into_iter()
        .rev()
        .flat_map(|m| m.parts)
        .find_map(|part| {
            if let MessagePart::ToolResult {
                is_error, output, ..
            } = part
            {
                Some((is_error, output))
            } else {
                None
            }
        })
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_worktree_create_and_list_are_separate_reviewed_decisions() {
    let (f, provider, mut h) =
        setup(json!({"action":"worktree_create","name":"test-space"}), "").await;
    let id = h.session_id;
    let path = base(&h).join("test-space");
    let head = git(&f, &["rev-parse", "HEAD"]);
    let screen = preview(&mut h).await;
    assert!(
        screen.contains("Create managed worktree test-space") && screen.contains(&head),
        "{screen}"
    );
    assert!(!path.exists());
    host_key_plain(&mut h, KeyCode::Char('y')).await;
    let (error, output) = finish(&mut h).await;
    assert!(!error, "{output}");
    assert!(output.contains(&head) && output.contains("truongcode/test-space"));
    assert!(!output.contains(&h.runtime.workspace_key));
    assert!(!path.join("startup-ran").exists());
    assert_eq!(
        std::fs::read_to_string(path.join("tracked.txt")).unwrap(),
        "committed"
    );
    assert_eq!(
        std::fs::read_to_string(f.workspace.join("tracked.txt")).unwrap(),
        "dirty"
    );
    assert_eq!(h.session_id, id);
    provider.queue(tool_use_sse(
        "inventory",
        "session_control",
        &json!({"action":"worktree_list"}),
    ));
    provider.queue(text_sse("listed"));
    submit_draft(&mut h, "show managed worktrees").await;
    let screen = preview(&mut h).await;
    assert!(
        screen.contains("List managed worktrees") && screen.contains("truongcode/test-space"),
        "{screen}"
    );
    host_key_plain(&mut h, KeyCode::Char('y')).await;
    let (error, output) = finish(&mut h).await;
    assert!(!error, "{output}");
    assert!(output.contains("truongcode/test-space") && output.contains(&head));
    assert!(!output.contains(&h.runtime.workspace_key));
    assert_eq!(provider.turn_requests().len(), 4);
    assert_eq!(h.session_id, id);
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_worktree_changed_head_policy_job_and_credentials_drop_the_approval() {
    for change in ["head", "deny", "policy", "credential", "owner"] {
        let (f, provider, mut h) =
            setup(json!({"action":"worktree_create","name":"no-write"}), "").await;
        let path = base(&h).join("no-write");
        preview(&mut h).await;
        let job = h.active_job;
        match change {
            "head" => {
                git(&f, &["commit", "-qm", "new", "--allow-empty"]);
            }
            "policy" => f.write_workspace_file("opencode.toml", "terminal_session_control=false"),
            "credential" => f
                .paths
                .auth_store()
                .save_api_key("anthropic", "no-write")
                .unwrap(),
            _ => {}
        }
        host_key_plain(
            &mut h,
            if change == "deny" {
                KeyCode::Esc
            } else {
                KeyCode::Char('y')
            },
        )
        .await;
        if change == "owner" {
            h.active_job = Some(job.unwrap() + 1);
            request(&mut h).await;
            h.active_job = job;
        }
        let (error, output) = finish(&mut h).await;
        assert!(error, "{change}: {output}");
        assert!(!path.exists(), "{change}");
        assert_eq!(git(&f, &["branch", "--format=%(refname:short)"]), "main");
        if change == "credential" {
            assert!(!output.contains("no-write"));
        }
        provider.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_worktree_refuses_untrusted_input_and_denied_git_actions_before_prompt() {
    for (args, policy) in [
        (json!({"action":"worktree_list","name":"unsafe"}), ""),
        (json!({"action":"worktree_create","name":"../unsafe"}), ""),
        (
            json!({"action":"worktree_create","name":"tui-test-key"}),
            "",
        ),
        (
            json!({"action":"worktree_create","name":"forbidden"}),
            "edit='deny'",
        ),
        (
            json!({"action":"worktree_create","name":"forbidden"}),
            "edit={'.'='deny'}",
        ),
        (json!({"action":"worktree_list"}), "shell='deny'"),
        (json!({"action":"worktree_list"}), "read='deny'"),
    ] {
        let (f, provider, mut h) = setup(args, policy).await;
        let (error, output) = finish(&mut h).await;
        assert!(error, "{output}");
        assert!(
            !output.contains("unsafe")
                && !output.contains("tui-test-key")
                && !output.contains(&h.runtime.workspace_key),
            "{output}"
        );
        h.drain_events();
        assert!(h.state.pending_permission.is_none());
        assert_eq!(git(&f, &["branch", "--format=%(refname:short)"]), "main");
        provider.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_worktree_list_does_not_release_a_changed_inventory() {
    let (f, provider, mut h) = setup(json!({"action":"worktree_list"}), "").await;
    assert!(preview(&mut h).await.contains("No managed worktrees"));
    git(&f, &["commit", "-qm", "changed", "--allow-empty"]);
    host_key_plain(&mut h, KeyCode::Char('y')).await;
    let (error, output) = finish(&mut h).await;
    assert!(error, "{output}");
    assert!(!output.contains("No managed worktrees"));
    provider.shutdown();
}

use opencode_storage::repository::SessionGoal;

async fn move_setup(
    extra: &str,
) -> (
    TuiFixture,
    MockAnthropic,
    Host,
    SessionRecord,
    SessionRecord,
    PathBuf,
) {
    let provider = MockAnthropic::start_scripted(Vec::new()).await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config(&format!("{ON}[permissions]\nsubagent='allow'\n{extra}"));
    let config = std::fs::read_to_string(f.workspace.join("opencode.toml")).unwrap();
    init(
        &f,
        &format!("{config}\n[worktree]\nstartup='echo unsafe > startup-ran'\n"),
    );
    let mut host = test_host(&f).await;
    host.rename_session(host.session_id, "Requesting tab".into());
    let family = saved_session(&host, "Target title", None);
    let child = saved_session(&host, "Reviewed child", Some(family.id));
    let goal = SessionGoal {
        revision: Uuid::new_v4(),
        objective: "Private goal".into(),
        rounds: 1,
        stalls: 1,
        complete: false,
        reason: "Paused".into(),
    };
    assert!(host
        .runtime
        .repository
        .compare_exchange_goal(&family, None, Some(&goal))
        .unwrap());
    let create = crate::worktrees::review_worktree_create(
        &host.runtime.workspace_root,
        &f.paths.data_dir,
        "move-to",
    )
    .unwrap();
    let destination = PathBuf::from(create.destination());
    create.create(|| true).unwrap();
    provider.queue(tool_use_sse(
        "move",
        "session_control",
        &json!({"action":"move","session_id":family.id,"name":"move-to"}),
    ));
    provider.queue(text_sse("finished"));
    submit_draft(&mut host, "move the reviewed conversation").await;
    (f, provider, host, family, child, destination)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_managed_move_relocates_only_the_exact_reviewed_family_and_clears_its_goal() {
    let (_f, provider, mut h, root, child, destination) = move_setup("").await;
    let original = h.session_id;
    let screen = preview(&mut h).await;
    assert!(
        screen.contains("Target title")
            && screen.contains("Reviewed child")
            && screen.contains("clears saved goals"),
        "{screen}"
    );
    assert!(!screen.contains("Private goal"));
    assert!(h.runtime.repository.session_goal(&root).unwrap().is_some());
    host_key_plain(&mut h, KeyCode::Char('y')).await;
    let (error, output) = finish(&mut h).await;
    assert!(!error, "{output}");
    assert!(output.contains(&root.id.to_string()));
    let repo = &h.runtime.repository;
    for row in [&root, &child] {
        let moved = repo.get_session(row.id).unwrap().unwrap();
        assert_eq!(
            moved.workspace_path,
            opencode_core::normalize_path(&destination)
        );
        assert_eq!(moved.parent_id, row.parent_id);
        assert!(repo.session_goal(&moved).unwrap().is_none());
    }
    assert_eq!(h.session_id, original);
    assert_eq!(
        repo.get_session(original).unwrap().unwrap().workspace_path,
        h.runtime.workspace_key
    );
    assert!(!destination.join("startup-ran").exists());
    assert!(destination.join("tracked.txt").exists());
    let transcript = &provider.turn_requests()[1];
    for private in [
        "Private goal",
        "Target title",
        "Reviewed child",
        &child.id.to_string(),
    ] {
        assert!(!transcript.contains(private));
    }
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_managed_move_refuses_revised_objective_family_destination_or_policy() {
    for change in ["goal", "child", "branch", "policy", "deny"] {
        let (f, provider, mut h, root, child, _) = move_setup("").await;
        let repo = h.runtime.repository.clone();
        preview(&mut h).await;
        match change {
            "goal" => {
                let previous = repo.session_goal(&root).unwrap().unwrap();
                let updated = SessionGoal {
                    revision: Uuid::new_v4(),
                    objective: "updated".into(),
                    ..previous.clone()
                };
                assert!(repo
                    .compare_exchange_goal(&root, Some(previous.revision), Some(&updated))
                    .unwrap());
            }
            "child" => {
                repo.update_session_title(child.id, "new child title")
                    .unwrap();
            }
            "branch" => {
                git(
                    &f,
                    &[
                        "worktree",
                        "lock",
                        "--",
                        base(&h).join("move-to").to_str().unwrap(),
                    ],
                );
            }
            "policy" => f.write_workspace_file("opencode.toml", "terminal_session_control=false"),
            _ => {}
        }
        host_key_plain(
            &mut h,
            if change == "deny" {
                KeyCode::Esc
            } else {
                KeyCode::Char('y')
            },
        )
        .await;
        let (error, output) = finish(&mut h).await;
        assert!(error, "{change}: {output}");
        for row in [&root, &child] {
            let active = repo.get_session(row.id).unwrap().unwrap();
            assert_eq!(active.workspace_path, h.runtime.workspace_key);
        }
        assert!(repo.session_goal(&root).unwrap().is_some());
        provider.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_managed_move_checks_title_secrets_and_edit_policy_before_showing_any_preview() {
    for change in ["title", "edit", "archive"] {
        let (_f, provider, mut h, root, child, _) =
            move_setup(if change == "edit" { "edit='deny'" } else { "" }).await;
        let repo = h.runtime.repository.clone();
        if change == "title" {
            repo.update_session_title(child.id, "contains tui-test-key")
                .unwrap();
        }
        if change == "archive" {
            repo.set_session_archived(root.id, true).unwrap();
        }
        let (error, output) = finish(&mut h).await;
        assert!(error, "{output}");
        assert!(!output.contains("tui-test-key") && !output.contains("Target title"));
        assert_eq!(
            repo.get_session(root.id).unwrap().unwrap().workspace_path,
            h.runtime.workspace_key
        );
        h.drain_events();
        assert!(h.state.pending_permission.is_none());
        provider.shutdown();
    }
}

async fn removal_setup(args: Value, policy: &str) -> (TuiFixture, MockAnthropic, Host, PathBuf) {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse("remove", "session_control", &args),
        text_sse("reviewed"),
    ])
    .await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config(&format!("{ON}[permissions]\nsubagent='allow'\n{policy}"));
    let config = std::fs::read_to_string(f.workspace.join("opencode.toml")).unwrap();
    init(&f, &config);
    let mut host = test_host(&f).await;
    host.rename_session(host.session_id, "Requesting tab".into());
    let review = crate::worktrees::review_worktree_create(
        &host.runtime.workspace_root,
        &f.paths.data_dir,
        "scratch-branch",
    )
    .unwrap();
    let dest = PathBuf::from(review.destination());
    review.create(|| true).unwrap();
    // Every removal test is confined to a disposable worktree owned by this fixture.
    assert!(dest
        .canonicalize()
        .unwrap()
        .starts_with(f._root.path().canonicalize().unwrap()));
    (f, provider, host, dest)
}

fn removal() -> Value {
    json!({"action":"worktree_remove","name":"scratch-branch"})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_managed_removal_needs_a_painted_approval_and_keeps_branch_commits_and_main_files()
{
    let (f, provider, mut h, dest) = removal_setup(removal(), "").await;
    let session = h.session_id;
    let head = git(&f, &["rev-parse", "HEAD"]);
    submit_draft(&mut h, "remove scratch-branch").await;
    removal_approval(&mut h, "keep branch").await;
    host_key_plain(&mut h, KeyCode::Char('y')).await;
    assert!(h
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    let screen = paint(&mut h, 156, 48);
    assert!(
        screen.contains("Remove managed worktree scratch-branch")
            && screen.contains("This cannot be undone")
            && screen.contains(&head),
        "{screen}"
    );
    assert!(dest.exists());
    host_key_plain(&mut h, KeyCode::Char('y')).await;
    let (error, output) = finish(&mut h).await;
    assert!(!error, "{output}");
    assert!(!dest.exists());
    assert_eq!(h.session_id, session);
    assert_eq!(git(&f, &["rev-parse", "truongcode/scratch-branch"]), head);
    assert_eq!(
        std::fs::read_to_string(f.workspace.join("tracked.txt")).unwrap(),
        "committed"
    );
    assert!(!provider.turn_requests()[1].contains(&opencode_core::normalize_path(&dest)));
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_managed_removal_refuses_dirty_ignored_in_use_denied_and_force_before_review() {
    use opencode_core::background_shells::BackgroundShells;
    for change in [
        "dirty",
        "ignored",
        "chat",
        "shell",
        "policy",
        "force",
        "credential",
    ] {
        let mut action = removal();
        if change == "force" {
            action["force"] = json!(true);
        }
        let (f, provider, mut h, dest) = removal_setup(
            action,
            if change == "policy" {
                "edit='deny'"
            } else {
                ""
            },
        )
        .await;
        let claim = if change == "shell" {
            Some(BackgroundShells::global().claim_workdir(&dest).unwrap())
        } else {
            None
        };
        match change {
            "dirty" => std::fs::write(dest.join("tracked.txt"), "uncommitted").unwrap(),
            "ignored" => {
                std::fs::write(f.workspace.join(".git/info/exclude"), "secret.tmp\n").unwrap();
                std::fs::write(dest.join("secret.tmp"), "keep").unwrap();
            }
            "chat" => {
                h.runtime
                    .repository
                    .create_session(&NewSession::new(
                        opencode_core::normalize_path(&dest),
                        "test-model",
                    ))
                    .unwrap();
            }
            "credential" => f
                .paths
                .auth_store()
                .save_api_key("anthropic", "scratch-branch")
                .unwrap(),
            _ => {}
        }
        submit_draft(&mut h, "remove the reviewed checkout").await;
        let (error, output) = finish(&mut h).await;
        assert!(error, "{change}: {output}");
        assert!(!output.contains(&opencode_core::normalize_path(&dest)));
        assert!(dest.join("tracked.txt").exists());
        if change == "ignored" {
            assert!(dest.join("secret.tmp").exists());
        }
        h.drain_events();
        assert!(h.state.pending_permission.is_none());
        drop(claim);
        provider.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_managed_removal_rechecks_presence_revision_and_policy_after_approval() {
    for change in [
        "deny",
        "lease",
        "file",
        "policy",
        "chat",
        "credential",
        "job",
    ] {
        let (f, provider, mut h, dest) = removal_setup(removal(), "").await;
        submit_draft(&mut h, "remove this unused checkout").await;
        removal_approval(&mut h, change).await;
        let screen = paint(&mut h, 156, 48);
        assert!(h.state.permission_view.unwrap().review_complete, "{screen}");
        assert!(screen.contains("This cannot be undone"));
        match change {
            "file" => std::fs::write(dest.join("do-not-delete"), "keep").unwrap(),
            "policy" => f.write_workspace_file("opencode.toml", "terminal_session_control=false"),
            "chat" => {
                h.runtime
                    .repository
                    .create_session(&NewSession::new(
                        opencode_core::normalize_path(&dest),
                        "test-model",
                    ))
                    .unwrap();
            }
            "credential" => f
                .paths
                .auth_store()
                .save_api_key("anthropic", "scratch-branch")
                .unwrap(),
            _ => {}
        }
        host_key_plain(
            &mut h,
            if change == "deny" {
                KeyCode::Esc
            } else {
                KeyCode::Char('y')
            },
        )
        .await;
        if matches!(change, "lease" | "job") {
            let job = h.active_job;
            let event = tokio::time::timeout(Duration::from_secs(10), h.bg_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(&event, Background::SessionControl(_)));
            if change == "lease" {
                h.checkout_owner = Arc::new(());
            } else {
                h.active_job = Some(job.unwrap() + 1);
            }
            h.handle_background(event).await;
            h.active_job = job;
        }
        let (error, output) = finish(&mut h).await;
        assert!(error, "{change}: {output}");
        assert!(dest.join("tracked.txt").exists());
        if change == "file" {
            assert!(dest.join("do-not-delete").exists());
        }
        provider.shutdown();
    }
}

async fn start_current_move(
    policy: &str,
    action: Option<Value>,
) -> (TuiFixture, MockAnthropic, Host, PathBuf) {
    let provider = MockAnthropic::start_scripted(Vec::new()).await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_global_config(&format!("{ON}[permissions]\nsubagent='allow'\n{policy}"));
    let config = std::fs::read_to_string(f.workspace.join("opencode.toml")).unwrap();
    init(
        &f,
        &format!("{config}\n[worktree]\nstartup='echo unsafe > startup-ran'\n"),
    );
    let mut h = test_host(&f).await;
    h.rename_session(h.session_id, "Review my current chat".into());
    let create = crate::worktrees::review_worktree_create(
        &h.runtime.workspace_root,
        &f.paths.data_dir,
        "move-to",
    )
    .unwrap();
    let dest = PathBuf::from(create.destination());
    create.create(|| true).unwrap();
    let input = action.unwrap_or_else(|| json!({"action":"move","current":true,"name":"move-to"}));
    provider.queue(tool_use_sse("move", "session_control", &input));
    provider.queue(text_sse("I requested the review."));
    submit_draft(&mut h, "Please move this chat").await;
    (f, provider, h, dest)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_current_move_waits_for_a_clean_finish_and_a_separate_visible_confirmation() {
    let (_f, provider, mut h, dest) = start_current_move("", None).await;
    let source = h.runtime.workspace_root.clone();
    let id = h.session_id;
    let db = h.runtime.repository.clone();
    let child = saved_session(&h, "Existing worker", Some(id));
    let screen = preview(&mut h).await;
    assert!(
        screen.contains("Review moving this chat")
            && screen.contains("move-to")
            && screen.contains("Nothing moves"),
        "{screen}"
    );
    host_key_plain(&mut h, KeyCode::Char('y')).await;
    request(&mut h).await;
    assert!(h.proposed_move.is_some());
    assert_eq!(h.runtime.workspace_root, source);
    let (error, output) = finish(&mut h).await;
    assert!(!error && output.contains("unchanged"), "{output}");
    assert!(h.proposed_move.is_none());
    assert_eq!(h.runtime.workspace_root, source);
    assert!(matches!(h.state.overlay, Overlay::Workspaces(_)));
    let screen = paint(&mut h, 156, 48);
    assert!(
        screen.contains("Move this chat?")
            && screen.contains("move-to")
            && screen.contains("Workers moving with this chat · 1"),
        "{screen}"
    );
    let messages = db.load_messages(id).unwrap();
    host_key_plain(&mut h, KeyCode::Char('y')).await;
    assert_eq!(h.session_id, id);
    assert_eq!(h.runtime.workspace_root, dest);
    for chat in [id, child.id] {
        assert_eq!(
            db.get_session(chat).unwrap().unwrap().workspace_path,
            opencode_core::normalize_path(&dest)
        );
    }
    assert_eq!(db.load_messages(id).unwrap(), messages);
    assert_eq!(provider.turn_requests().len(), 2);
    assert!(!dest.join("startup-ran").exists() && !source.join("startup-ran").exists());
    h.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_current_move_rejects_ambiguous_targets_and_editor_denials_before_review() {
    for (policy, args) in [
        ("edit='deny'", None),
        ("", Some(json!({"action":"move","name":"move-to"}))),
        (
            "",
            Some(
                json!({"action":"move","name":"move-to","current":true,"session_id":Uuid::new_v4()}),
            ),
        ),
        (
            "",
            Some(json!({"action":"move","name":"../move-to","current":true})),
        ),
    ] {
        let (_f, provider, mut h, dest) = start_current_move(policy, args).await;
        let (error, output) = finish(&mut h).await;
        assert!(error, "{output}");
        assert!(h.proposed_move.is_none() && h.state.pending_permission.is_none());
        assert!(!matches!(h.state.overlay, Overlay::Workspaces(_)));
        assert_ne!(h.runtime.workspace_root, dest);
        provider.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_current_move_cannot_survive_denial_replacement_draft_policy_or_history_changes() {
    for change in [
        "deny", "revoke", "draft", "source", "dismiss", "history", "lock", "policy",
    ] {
        let (f, provider, mut h, dest) = start_current_move("", None).await;
        let id = h.session_id;
        let original = h.runtime.workspace_key.clone();
        let db = h.runtime.repository.clone();
        preview(&mut h).await;
        host_key_plain(
            &mut h,
            if change == "deny" {
                KeyCode::Esc
            } else {
                KeyCode::Char('y')
            },
        )
        .await;
        if change != "deny" {
            request(&mut h).await;
            assert!(h.proposed_move.is_some());
        }
        match change {
            "revoke" => h.checkout_owner = Arc::new(()),
            "draft" => {
                h.drain_events();
                host_key_plain(&mut h, KeyCode::Char('a')).await;
                assert_eq!(h.state.composer.text(), "a");
            }
            "source" => f.write_workspace_file("opencode.toml", "terminal_session_control=false"),
            _ => {}
        }
        let (error, _) = finish(&mut h).await;
        assert_eq!(error, change == "deny", "{change}");
        assert!(h.proposed_move.is_none());
        if matches!(change, "deny" | "revoke" | "draft" | "source") {
            assert!(
                !matches!(h.state.overlay, Overlay::Workspaces(_)),
                "{change}"
            );
        } else {
            let screen = paint(&mut h, 156, 48);
            assert!(screen.contains("Move this chat?"), "{change}: {screen}");
            match change {
                "history" => {
                    db.append_message(&Message::text(id, Role::User, "changed while reviewing", 3))
                        .unwrap();
                }
                "lock" => {
                    git(&f, &["worktree", "lock", "--", dest.to_str().unwrap()]);
                }
                "policy" => {
                    f.write_workspace_file("opencode.toml", "terminal_session_control=false")
                }
                _ => {}
            }
            host_key_plain(
                &mut h,
                if change == "dismiss" {
                    KeyCode::Esc
                } else {
                    KeyCode::Char('y')
                },
            )
            .await;
        }
        assert_eq!(
            db.get_session(id).unwrap().unwrap().workspace_path,
            original,
            "{change}"
        );
        assert_eq!(h.runtime.workspace_key, original);
        assert!(!dest.join("startup-ran").exists());
        provider.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_current_move_drops_consent_on_late_stop_or_an_incomplete_turn() {
    for stop in [
        TurnStopReason::Cancelled,
        TurnStopReason::MaxSteps,
        TurnStopReason::Error,
    ] {
        let (_f, provider, mut h, dest) = start_current_move("", None).await;
        let id = h.session_id;
        preview(&mut h).await;
        host_key_plain(&mut h, KeyCode::Char('y')).await;
        request(&mut h).await;
        assert!(h.proposed_move.is_some());
        let mut event = tokio::time::timeout(Duration::from_secs(12), h.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        // Exercise disagreement with a completed event already on the
        // broadcast channel. The final job receipt must also be clean.
        let Background::Turn {
            result: Ok(outcome),
            ..
        } = &mut event
        else {
            panic!("expected turn receipt")
        };
        outcome.reason = stop;
        if stop == TurnStopReason::Cancelled {
            h.cancel_turn();
        }
        h.handle_background(event).await;
        assert_eq!(h.session_id, id);
        assert!(h.proposed_move.is_none());
        assert!(!matches!(h.state.overlay, Overlay::Workspaces(_)));
        assert_ne!(h.runtime.workspace_root, dest);
        assert_eq!(
            h.runtime
                .repository
                .get_session(id)
                .unwrap()
                .unwrap()
                .workspace_path,
            h.runtime.workspace_key
        );
        assert!(!dest.join("startup-ran").exists());
        provider.shutdown();
    }
}
