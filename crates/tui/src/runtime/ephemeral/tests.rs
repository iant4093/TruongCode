use super::*;
use crate::runtime::{database_path, PermissionMode, RuntimeOptions, SqliteRepository};
use opencode_core::{
    agent::WorkerSnapshots,
    PermissionAction::Shell,
    PermissionEffect::{Allow, Deny},
};
use tempfile::TempDir;

fn setup() -> (TempDir, RuntimeOptions, ConfigPaths) {
    let home = TempDir::new().unwrap();
    let root = crate::runtime::canonicalize_workspace(home.path()).unwrap();
    let workspace = root.join("project");
    fs::create_dir(&workspace).unwrap();
    let paths = ConfigPaths::from_roots(root.join("config"), root.join("data"), &workspace)
        .with_model_catalog(root.join("catalog.toml"));
    fs::write(
        root.join("catalog.toml"),
        r#"
[[providers]]
id = "anthropic"
kind = "anthropic"
base_url = "http://127.0.0.1:1"
api_key_env = "TRUONGCODE_TEMPORARY_TEST"
[[models]]
id = "local"
provider = "anthropic"
context_window = 200000
max_output = 16384
input_cost_per_mtok = 0.0
output_cost_per_mtok = 0.0
"#,
    )
    .unwrap();
    fs::create_dir_all(&paths.global_config_dir).unwrap();
    fs::write(
        &paths.global_config,
        r#"
default_model = "local"
title_model = "local"
local_artifacts = true
background_compaction = true
[agents.build]
model = "local"
[agents.explore]
model = "local"
[agents.plan]
model = "local"
"#,
    )
    .unwrap();
    paths
        .auth_store()
        .save_api_key("anthropic", "fake-local-key")
        .unwrap();
    let mut options = RuntimeOptions::new(workspace)
        .with_paths(paths.clone())
        .with_state_root(root.join("state"))
        .with_permission_mode(PermissionMode::AutoApprove);
    options.ephemeral = true;
    (home, options, paths)
}

#[tokio::test]
async fn private_history_and_worker_snapshots_share_the_run_and_never_the_profile() {
    let (_home, options, paths) = setup();
    let state = options.state_root.clone().unwrap();
    let rt = Runtime::build(options).await.unwrap();
    assert!(rt.loaded.config.local_artifacts);
    assert!(rt.loaded.config.title_model.is_some());
    assert!(rt.title_generation.is_none());
    assert!(rt.change_root.is_none());
    assert!(!rt.tools.iter().any(|t| t.name() == "artifact"));
    assert!(rt.for_terminal_tab(rt.mode).is_err());
    let root = rt.temporary.as_ref().unwrap().0.scratch.path.clone();
    assert!(rt.snapshot_manager.git_dir().starts_with(&root));
    assert!(rt.db_path.starts_with(&root));
    assert!(rt.tool_output_dir.starts_with(&root));
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(fs::metadata(&root).unwrap().mode() & 0o777, 0o700);
    }
    let parent = rt.create_session().unwrap();
    let runner = rt.runner_for(&parent);
    let cfg = runner.config();
    assert!(cfg.title_model.is_none());
    assert_eq!(cfg.tool_output_dir.as_ref(), Some(&rt.tool_output_dir));
    let snapshot = cfg.snapshots.clone();
    let file = rt.workspace_root.join("notes.txt");
    fs::write(&file, "original").unwrap();
    let child = Uuid::new_v4();
    let caller = Uuid::new_v4();
    let worker = WorkerSnapshots::new(snapshot.clone(), parent.id, caller);
    let saved = worker
        .snapshot(child, Uuid::new_v4(), std::slice::from_ref(&file))
        .await
        .unwrap();
    assert_eq!(saved.session_id, parent.id);
    assert_eq!(saved.message_id, caller);
    assert_eq!(
        snapshot.latest(parent.id).await.unwrap().as_ref(),
        Some(&saved)
    );
    assert!(snapshot.latest(child).await.unwrap().is_none());
    assert!(rt.repository.latest_snapshot(parent.id).unwrap().is_none());
    fs::write(&file, "modified").unwrap();
    assert!(worker.restore(Uuid::new_v4()).await.is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "modified");
    worker.restore(saved.id).await.unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "original");
    fs::write(&file, "kept").unwrap();
    assert!(!rt.db_path.exists());
    assert!(!database_path(&paths).exists());
    assert!(!state.exists());
    fs::create_dir_all(&rt.tool_output_dir).unwrap();
    fs::write(rt.tool_output_dir.join("spill"), "temporary").unwrap();
    rt.shutdown().await;
    assert!(snapshot.latest(parent.id).await.is_err());
    assert!(worker.restore(saved.id).await.is_err());
    drop(runner);
    drop(rt);
    assert!(root.exists());
    drop(worker);
    drop(snapshot);
    assert!(!root.exists());
    assert_eq!(fs::read_to_string(&file).unwrap(), "kept");
    assert!(!database_path(&paths).exists());
}

#[tokio::test]
async fn headless_runtime_keeps_real_denials_and_live_revocation_without_new_grants() {
    let (_home, options, paths) = setup();
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    let key = opencode_core::normalize_path(&options.workspace_root);
    db.upsert_approval(&key, Shell, "*", Deny).unwrap();
    db.upsert_approval(&key, Shell, "list", Allow).unwrap();
    let rt = Runtime::build(options).await.unwrap();
    let real_rules = db.list_approvals(&key).unwrap();
    assert!(rt.repository.list_approvals(&key).unwrap().is_empty());
    assert_eq!(rt.permission_engine.evaluate(Shell, "echo"), Deny);
    assert_eq!(rt.permission_engine.evaluate(Shell, "list"), Allow);
    db.delete_approval(&key, Shell, "list").unwrap();
    assert_eq!(rt.permission_engine.evaluate(Shell, "list"), Deny);
    assert_eq!(db.list_approvals(&key).unwrap(), real_rules[..1]);
    assert!(db.list_sessions().unwrap().is_empty());
    rt.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn moved_workspace_cannot_keep_using_saved_grants_or_capture_another_checkout() {
    let (home, options, paths) = setup();
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    let key = opencode_core::normalize_path(&options.workspace_root);
    db.upsert_approval(&key, Shell, "list", Allow).unwrap();
    let rt = Runtime::build(options).await.unwrap();
    assert_eq!(rt.permission_engine.evaluate(Shell, "list"), Allow);
    fs::rename(&rt.workspace_root, home.path().join("moved")).unwrap();
    fs::create_dir(&rt.workspace_root).unwrap();
    let file = rt.workspace_root.join("unrelated");
    fs::write(&file, "preserved").unwrap();
    assert_eq!(rt.permission_engine.evaluate(Shell, "list"), Deny);
    assert!(rt
        .runner_snapshots()
        .snapshot(Uuid::new_v4(), Uuid::new_v4(), std::slice::from_ref(&file))
        .await
        .is_err());
    assert!(!rt.snapshot_manager.git_dir().exists());
    assert_eq!(fs::read_to_string(file).unwrap(), "preserved");
    rt.shutdown().await;
}

#[tokio::test]
async fn temporary_runs_reject_interactive_or_shared_state_and_leave_normal_builds_unchanged() {
    let (_home, options, paths) = setup();
    let repo = SqliteRepository::open_in_memory().unwrap();
    let shared = options.clone().with_repository(repo.clone());
    let interactive = options
        .clone()
        .with_permission_mode(PermissionMode::Interactive);
    for bad in [shared, interactive] {
        assert!(matches!(
            Runtime::build(bad).await,
            Err(RuntimeError::TemporaryStorage)
        ));
    }
    assert!(!database_path(&paths).exists());
    assert!(repo.list_sessions().unwrap().is_empty());
    let mut normal = options;
    normal.ephemeral = false;
    let rt = Runtime::build(normal).await.unwrap();
    assert!(rt.temporary.is_none());
    assert_eq!(rt.db_path, database_path(&paths));
    assert!(rt.db_path.is_file());
    assert!(rt.title_generation.is_some());
    assert!(rt.tools.iter().any(|tool| tool.name() == "artifact"));
    rt.shutdown().await;
}

#[test]
fn scratch_never_uses_a_protected_root_or_a_directory_below_it() {
    let home = TempDir::new().unwrap();
    let root = crate::runtime::canonicalize_workspace(home.path()).unwrap();
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    for input in [&nested, &root] {
        assert!(Scratch::create(input, &[root.as_path()]).is_err());
    }
    assert_eq!(fs::read_dir(nested).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn scratch_rejects_aliases_and_never_cleans_a_replacement() {
    use std::os::unix::fs::symlink;
    let home = TempDir::new().unwrap();
    let root = home.path().canonicalize().unwrap();
    let dir = root.join("private");
    fs::create_dir(&dir).unwrap();
    let alias = root.join("alias");
    symlink(&dir, &alias).unwrap();
    assert!(Scratch::create(&alias, &[]).is_err());
    assert!(Scratch::create(&dir, &[alias.as_path()]).is_err());
    let guard = Scratch::create(&dir, &[]).unwrap();
    let path = guard.path.clone();
    fs::rename(&path, root.join("moved")).unwrap();
    fs::create_dir(&path).unwrap();
    let marker = path.join("marker");
    fs::write(&marker, "do not remove").unwrap();
    assert!(!guard.current());
    drop(guard);
    assert_eq!(fs::read_to_string(marker).unwrap(), "do not remove");
}

#[tokio::test]
async fn temporary_chat_keeps_default_approvals_without_creating_the_selected_history() {
    let (_home, options, paths) = setup();
    let paths = paths
        .with_history_database("history/local.db".as_ref())
        .unwrap();
    let ordinary = SqliteRepository::open_history(paths.approval_database_path()).unwrap();
    let key = opencode_core::normalize_path(&options.workspace_root);
    ordinary.upsert_approval(&key, Shell, "*", Deny).unwrap();
    let opts = options.with_paths(paths.clone());
    let runtime = Runtime::build(opts.clone()).await.unwrap();
    assert_eq!(runtime.permission_engine.evaluate(Shell, "list"), Deny);
    assert!(!database_path(&paths).exists());
    runtime.shutdown().await;
    let selected = SqliteRepository::open_history(database_path(&paths)).unwrap();
    selected.upsert_approval(&key, Shell, "*", Allow).unwrap();
    let runtime = Runtime::build(opts).await.unwrap();
    assert_eq!(runtime.permission_engine.evaluate(Shell, "list"), Deny);
    runtime.shutdown().await;
    assert!(selected.list_sessions().unwrap().is_empty());
    assert!(ordinary.list_sessions().unwrap().is_empty());
}
