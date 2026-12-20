use super::*;
use crate::terminal::{TerminalEventSink, TerminalExitEvent, TerminalManager, TerminalOutputEvent};
use opencode_core::background_shells::{
    BackgroundShells, ShellCompletion, ShellEntry, ShellStatus,
};

fn git_fixture(provider: &MockProvider) -> WorkspaceFixture {
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let nested = fixture.workspace.join("src");
    std::fs::create_dir(&nested).unwrap();
    write_project_config(&nested);
    init_git_workspace(&fixture.workspace);
    fixture
}

async fn create(runtime: &AppRuntime, name: &str) -> String {
    runtime
        .create_worktree(name, None)
        .await
        .unwrap()
        .worktree
        .path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_removal_protects_a_background_turn_in_a_subdirectory_without_stopping_it() {
    let (reply, release) = ScriptedTurn::gated(text_turn("done"));
    let provider = MockProvider::start(vec![reply]).await;
    let fixture = git_fixture(&provider);
    let (runtime, sink) = start_runtime(&fixture).await;
    let main = runtime.new_session().await.unwrap().session;
    let target = create(&runtime, "app").await;
    let other = create(&runtime, "app-copy").await;
    let sub = Path::new(&target).join("src");
    runtime
        .open_workspace(&sub.to_string_lossy())
        .await
        .unwrap();
    let nested = runtime.new_session().await.unwrap().session;
    let active = runtime.remove_worktree(&target).await.unwrap_err();
    assert!(active.contains("active worktree"), "{active}");
    runtime.load_session(&main.id.to_string()).await.unwrap();
    runtime
        .send_prompt_to_session(&nested.id.to_string(), "check")
        .await
        .unwrap();
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    let busy = runtime.remove_worktree(&target).await.unwrap_err();
    assert!(busy.contains("in use"), "{busy}");
    assert!(sub.join("opencode.toml").is_file());
    runtime.remove_worktree(&other).await.unwrap();
    assert!(!Path::new(&other).exists());
    assert_eq!(runtime.running_turns_debug().await[0].0, nested.id);
    assert_eq!(
        runtime
            .active_workspace_root()
            .await
            .unwrap()
            .canonicalize()
            .unwrap(),
        fixture.workspace.canonicalize().unwrap()
    );
    release.send(()).unwrap();
    assert!(matches!(
        wait_for_turn_finished(&sink, nested.id, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    runtime.remove_worktree(&target).await.unwrap();
    assert!(!sub.exists());
    runtime.shutdown().await;
}

struct QuietTerminal;
impl TerminalEventSink for QuietTerminal {
    fn output(&self, _: &TerminalOutputEvent) {}
    fn exit(&self, _: &TerminalExitEvent) {}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_removal_checks_pty_launch_directory_until_the_shell_exits() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = git_fixture(&provider);
    let (runtime, _) = start_runtime(&fixture).await;
    let target = create(&runtime, "terminal").await;
    let cwd = Path::new(&target).join("src");
    let terminals = TerminalManager::new(Arc::new(QuietTerminal));
    let shell = if cfg!(windows) { "cmd" } else { "sh" };
    let terminal = terminals
        .open_with_shell(&cwd, 80, 24, Some(shell))
        .unwrap();
    let error = runtime.remove_worktree(&target).await.unwrap_err();
    assert!(error.contains("in use"), "{error}");
    assert_eq!(terminals.list(), vec![terminal.clone()]);
    assert!(cwd.is_dir());
    assert!(terminals.close(&terminal.id));
    assert!(terminals.wait_until_idle(Duration::from_secs(15)));
    let reservation = BackgroundShells::global()
        .reserve_worktree_removal(Path::new(&target))
        .unwrap();
    assert!(terminals
        .open_with_shell(&cwd, 80, 24, Some(shell))
        .unwrap_err()
        .contains("being removed"));
    assert!(terminals.list().is_empty());
    drop(reservation);
    runtime.remove_worktree(&target).await.unwrap();
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_removal_observes_a_detached_shell_launch_and_preserves_its_history() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = git_fixture(&provider);
    let (runtime, _) = start_runtime(&fixture).await;
    let target = create(&runtime, "shell").await;
    let cwd = Path::new(&target).join("src");
    let registry = BackgroundShells::global();
    let id = Uuid::new_v4();
    let entry = Arc::new(
        ShellEntry::new(id, fixture._root.path(), "private-command", None).with_workdir(&cwd),
    );
    registry.register(entry.clone()).unwrap();
    let error = runtime.remove_worktree(&target).await.unwrap_err();
    assert!(error.contains("in use"), "{error}");
    assert!(!error.contains("private-command") && !error.contains(&target));
    assert_eq!(entry.kill_reason(), None);
    entry.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(0),
        signal: None,
        completed_at: entry.started_at() + 1,
    });
    runtime.remove_worktree(&target).await.unwrap();
    assert_eq!(registry.len(id), 1);
    assert!(!entry.notice_claimed());
    registry.remove_finished(id);
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_removal_requires_a_current_desktop_row_and_ignores_non_ui_lists() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = git_fixture(&provider);
    let (runtime, _) = start_runtime(&fixture).await;
    let target = crate::worktrees::create_worktree(
        &fixture.workspace,
        &fixture.paths.data_dir,
        "external",
        None,
    )
    .unwrap()
    .worktree;
    let independent =
        crate::worktrees::list_worktrees(&fixture.workspace, &fixture.paths.data_dir).unwrap();
    assert!(independent.worktrees.contains(&target));
    let unseen = runtime.remove_worktree(&target.path).await.unwrap_err();
    assert!(unseen.contains("Refresh Worktrees"), "{unseen}");
    runtime.list_worktrees().await.unwrap();
    let renamed = std::process::Command::new("git")
        .arg("-C")
        .arg(&target.path)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args(["-c", "core.hooksPath=/dev/null", "branch", "-m", "renamed"])
        .output()
        .unwrap();
    assert!(renamed.status.success());
    let stale = runtime.remove_worktree(&target.path).await.unwrap_err();
    assert!(stale.contains("Refresh Worktrees"), "{stale}");
    assert!(Path::new(&target.path).join("opencode.toml").is_file());
    runtime.list_worktrees().await.unwrap();
    runtime.remove_worktree(&target.path).await.unwrap();
    runtime.shutdown().await;
}
