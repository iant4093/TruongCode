use super::*;
use opencode_core::background_shells::{
    BackgroundShells, KillReason, ShellCompletion, ShellEntry, ShellStatus,
};

fn register(id: Uuid, workspace: &Path) -> Arc<ShellEntry> {
    let shell = Arc::new(ShellEntry::new(
        id,
        workspace,
        "demo --token=privateArg",
        None,
    ));
    BackgroundShells::global()
        .register(Arc::clone(&shell))
        .unwrap();
    shell
}

fn retire(job: &ShellEntry) {
    job.claim_notice();
    if job.status().is_running() {
        job.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: opencode_core::now_millis(),
        });
    }
    BackgroundShells::global().remove_finished(job.session_id());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn job_ipc_is_bound_to_the_displayed_chat_and_only_emits_a_protected_memory_tail() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    let (runtime, _) = start_runtime(&fixture).await;
    runtime.set_auto_resume(false).await.unwrap();
    let secondary = runtime.new_session().await.unwrap().session.id;
    let session = runtime.new_session().await.unwrap().session.id;
    let workspace = workspace_key(fixture.workspace_root());
    let root = opencode_tui::runtime::canonicalize_workspace(fixture.workspace_root()).unwrap();
    let job = register(session, &root);
    let foreign = register(session, &root.join("other"));
    let other = register(secondary, &root);
    job.append_output(
        b"finished step 3\nprivateArg\ndesktop-test-key\nTOKEN=redacted\nbad\x1b]evil\npartial",
    );
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let params = json!({"sessionId":session,"workspace":workspace});
    let list = invoke_ipc(&main, "list_session_jobs", params.clone()).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["id"], job.id());
    assert_eq!(
        list[0]["notification_id"],
        job.notification_id().to_string()
    );
    assert_eq!(list[0]["status"], "running");
    assert_eq!(list[0]["stopping"], false);
    assert!(list[0]["elapsed_ms"].as_i64().unwrap() >= 0);
    assert_eq!(list[0].as_object().unwrap().len(), 5);
    assert!(!list.to_string().contains("privateArg"));
    assert!(invoke_ipc(
        &main,
        "list_session_jobs",
        json!({"sessionId":secondary,"workspace":workspace})
    )
    .is_err());
    let target = json!({"sessionId":session,"workspace":workspace,"id":job.id(),"notificationId":job.notification_id()});
    let output = invoke_ipc(&main, "read_session_job", target.clone()).unwrap();
    assert_eq!(output["job"]["id"], job.id());
    assert_eq!(output["clipped"], true);
    let lines = output["lines"].to_string();
    assert!(lines.contains("finished step 3"));
    for value in [
        "desktop-test-key",
        "privateArg",
        "evil",
        "partial",
        "TOKEN=",
    ] {
        assert!(!lines.contains(value), "{value}");
    }
    let mut stale = target.clone();
    stale["notificationId"] = json!(Uuid::new_v4());
    for command in ["stop_session_job", "read_session_job"] {
        assert!(invoke_ipc(&main, command, stale.clone()).is_err());
    }
    assert_eq!(job.kill_reason(), None);
    let reply = invoke_ipc(&main, "stop_session_job", target.clone()).unwrap();
    assert_eq!(reply["stopping"], true);
    assert_eq!(job.kill_reason(), Some(KillReason::Killed));
    assert_eq!(other.kill_reason(), None);
    assert_eq!(foreign.kill_reason(), None);
    assert!(invoke_ipc(&main, "stop_session_job", target.clone()).is_err());
    job.finish(ShellCompletion {
        status: ShellStatus::Killed,
        exit_code: None,
        signal: None,
        completed_at: opencode_core::now_millis(),
    });
    let final_output = invoke_ipc(&main, "read_session_job", target.clone()).unwrap();
    assert_eq!(final_output["job"]["status"], "killed");
    assert!(
        !job.notice_claimed(),
        "manual review must not consume the model's notice"
    );
    assert!(job.claim_notice());
    assert!(invoke_ipc(&main, "read_session_job", target).is_err());
    assert_eq!(
        invoke_ipc(&main, "list_session_jobs", params).unwrap(),
        json!([])
    );
    for shell in [job, foreign, other] {
        retire(&shell);
    }
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn denied_permission_or_changed_chat_cannot_stop_a_reviewed_job() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file(
        "opencode.toml",
        &format!("default_model = \"{TEST_MODEL}\"\n[permissions]\nshell = \"ask\"\n"),
    );
    let (runtime, _) = start_runtime(&fixture).await;
    let first = runtime.new_session().await.unwrap().session.id;
    let workspace = workspace_key(fixture.workspace_root());
    let root = opencode_tui::runtime::canonicalize_workspace(fixture.workspace_root()).unwrap();
    let job = register(first, &root);
    let submit = || {
        let app = Arc::clone(&runtime);
        let workspace = workspace.clone();
        let shell = Arc::clone(&job);
        tokio::spawn(async move {
            app.stop_session_job(first, &workspace, shell.id(), shell.notification_id())
                .await
        })
    };
    let denied = submit();
    let request = wait_for_pending_permission(&runtime).await;
    assert_eq!(request.session_id, first);
    assert_eq!(request.action, PermissionAction::Shell);
    assert_eq!(request.target, format!("bash_kill {}", job.id()));
    assert!(runtime
        .reply_permission(&request.id.to_string(), PermissionDecision::Deny)
        .await
        .unwrap());
    assert!(denied.await.unwrap().is_err());
    let changed = submit();
    let request = next_request(&runtime, request.id).await;
    runtime.new_session().await.unwrap();
    let _ = runtime
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap();
    assert!(tokio::time::timeout(EVENT_TIMEOUT, changed)
        .await
        .unwrap()
        .unwrap()
        .is_err());
    assert!(runtime.list_session_jobs(first, &workspace).await.is_err());
    assert_eq!(job.kill_reason(), None);
    assert_eq!(provider.request_count(), 0);
    retire(&job);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn jobs_enforce_project_denials_and_read_only_modes_before_prompting() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    fixture.write_workspace_file(
        "opencode.toml",
        &format!("default_model = \"{TEST_MODEL}\"\n[permissions]\nshell = \"deny\"\n"),
    );
    let (runtime, _) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.unwrap().session.id;
    let workspace = workspace_key(fixture.workspace_root());
    let root = opencode_tui::runtime::canonicalize_workspace(fixture.workspace_root()).unwrap();
    let job = register(session, &root);
    for mode in [AgentMode::Build, AgentMode::Plan, AgentMode::Explore] {
        runtime.switch_mode(mode).await.unwrap();
        assert!(runtime
            .list_session_jobs(session, &workspace)
            .await
            .is_err());
        assert!(runtime
            .read_session_job(session, &workspace, job.id(), job.notification_id())
            .await
            .is_err());
        assert!(runtime
            .stop_session_job(session, &workspace, job.id(), job.notification_id())
            .await
            .is_err());
    }
    assert!(runtime.pending_permissions().await.is_empty());
    assert_eq!(job.kill_reason(), None);
    assert_eq!(provider.request_count(), 0);
    retire(&job);
    runtime.shutdown().await;
    provider.shutdown().await;
}

async fn next_request(
    runtime: &AppRuntime,
    previous: Uuid,
) -> opencode_core::permission::PermissionRequest {
    tokio::time::timeout(EVENT_TIMEOUT, async {
        loop {
            if let Some(request) = runtime
                .pending_permissions()
                .await
                .into_iter()
                .find(|request| request.id != previous)
            {
                break request;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_approval_covers_only_the_original_jobs_and_requires_per_job_access() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file(
        "opencode.toml",
        &format!("default_model = \"{TEST_MODEL}\"\n[permissions]\nshell = \"ask\"\n"),
    );
    let (runtime, _) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.unwrap().session.id;
    let workspace = workspace_key(fixture.workspace_root());
    let root = opencode_tui::runtime::canonicalize_workspace(fixture.workspace_root()).unwrap();
    let first = register(session, &root);
    let app = Arc::clone(&runtime);
    let listing = tokio::spawn(async move { app.list_session_jobs(session, &workspace).await });
    let list = wait_for_pending_permission(&runtime).await;
    assert_eq!(list.target, "bash_output list");
    let second = register(session, &root);
    assert!(runtime
        .reply_permission(&list.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    let one = next_request(&runtime, list.id).await;
    assert_eq!(one.target, format!("bash_output {}", first.id()));
    assert!(runtime
        .reply_permission(&one.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    let rows = tokio::time::timeout(EVENT_TIMEOUT, listing)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, first.id());
    assert_eq!(rows[0].notification_id, first.notification_id());
    assert_eq!(provider.request_count(), 0);
    retire(&first);
    retire(&second);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn read_only_mode_blocks_jobs_even_with_global_shell_access() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    let (runtime, _) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.unwrap().session.id;
    let workspace = workspace_key(fixture.workspace_root());
    let root = opencode_tui::runtime::canonicalize_workspace(fixture.workspace_root()).unwrap();
    let job = register(session, &root);
    assert_eq!(
        runtime
            .list_session_jobs(session, &workspace)
            .await
            .unwrap()
            .len(),
        1
    );
    for mode in [AgentMode::Plan, AgentMode::Explore] {
        runtime.switch_mode(mode).await.unwrap();
        assert!(runtime
            .list_session_jobs(session, &workspace)
            .await
            .is_err());
        assert!(runtime
            .read_session_job(session, &workspace, job.id(), job.notification_id())
            .await
            .is_err());
        assert!(runtime
            .stop_session_job(session, &workspace, job.id(), job.notification_id())
            .await
            .is_err());
    }
    assert_eq!(job.kill_reason(), None);
    assert!(!job.notice_claimed());
    assert_eq!(provider.request_count(), 0);
    retire(&job);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn withdrawing_a_claimed_job_notice_stops_both_active_and_auto_resumed_replies() {
    for idle in [false, true] {
        let (first, go) = ScriptedTurn::gated(text_turn("started"));
        let (reply, finish) = ScriptedTurn::gated(text_turn("withdrawn job answer"));
        let provider = MockProvider::start(vec![
            first,
            reply,
            ScriptedTurn::new(text_turn("new answer")),
        ])
        .await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let (host, _) = start_runtime(&fixture).await;
        let id = host.new_session().await.unwrap().session.id;
        let db = opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture))
            .unwrap();
        host.send_prompt("start the job").await.unwrap();
        wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
        let mut release = Some(go);
        if idle {
            release.take().unwrap().send(()).unwrap();
            wait_until_idle(&host, EVENT_TIMEOUT).await;
        }
        let root = opencode_tui::runtime::canonicalize_workspace(fixture.workspace_root()).unwrap();
        let job = register(id, &root);
        job.append_output(b"UNIQUE_JOB_RESULT");
        job.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: opencode_core::now_millis(),
        });
        if let Some(go) = release {
            go.send(()).unwrap();
        }
        wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
        assert!(non_title_requests(&provider)[1].contains("UNIQUE_JOB_RESULT"));
        let plan = db
            .plan_rewind_to_message(id, job.notification_id())
            .unwrap();
        db.apply_rewind(&plan).unwrap();
        let retained = db.load_messages(id).unwrap();
        assert_eq!(retained.len(), 2);
        finish.send(()).unwrap();
        wait_until_idle(&host, EVENT_TIMEOUT).await;
        assert_eq!(db.load_messages(id).unwrap(), retained);
        assert!(job.notice_claimed());
        host.send_prompt("new question").await.unwrap();
        wait_until_idle(&host, EVENT_TIMEOUT).await;
        assert_eq!(non_title_requests(&provider).len(), 3);
        assert!(!non_title_requests(&provider)[2].contains("UNIQUE_JOB_RESULT"));
        let latest = db.load_messages(id).unwrap();
        assert_eq!(latest.len(), 4);
        assert!(latest[3]
            .parts
            .iter()
            .any(|part| matches!(part,MessagePart::Text{text} if text=="new answer")));
        retire(&job);
        host.shutdown().await;
        provider.shutdown().await;
    }
}
