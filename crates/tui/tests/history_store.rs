//! Local history selection must not select a different permission policy.
mod support;
use opencode_core::{
    normalize_path,
    PermissionAction::Shell,
    PermissionEffect::{Allow, Deny},
};
use opencode_integrations::config::ConfigPaths;
use opencode_storage::repository::{NewSession, SqliteRepository};
use opencode_tui::runtime::{canonicalize_workspace, database_path, Runtime, RuntimeOptions};
use std::{fs, path::Path};
use support::MockCassetteServer;
use tempfile::TempDir;

fn setup(home: &TempDir, endpoint: &str) -> ConfigPaths {
    let root = canonicalize_workspace(home.path()).unwrap();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    let models = root.join("models.toml");
    fs::write(
        &models,
        format!(
            r#"
[[providers]]
id="test"
kind="openai_compat"
base_url="{endpoint}"
api_key_env="TRUONGCODE_T2569_TEST"
[[models]]
id="local"
provider="test"
context_window=200000
max_output=8192
input_cost_per_mtok=1.25
output_cost_per_mtok=5.5
"#
        ),
    )
    .unwrap();
    let paths = ConfigPaths::from_roots(root.join("config"), root.join("data"), &project)
        .with_model_catalog(models);
    fs::create_dir_all(&paths.global_config_dir).unwrap();
    fs::write(&paths.global_config, "default_model = \"local\"\n").unwrap();
    paths
        .auth_store()
        .save_api_key("test", "test-local-only")
        .unwrap();
    paths
}

fn selected(base: &ConfigPaths, name: &str) -> ConfigPaths {
    base.clone()
        .with_history_database(format!("history/{name}.db").as_ref())
        .unwrap()
}

fn options(paths: &ConfigPaths) -> RuntimeOptions {
    RuntimeOptions::new(paths.workspace_root.clone())
        .with_paths(paths.clone())
        .with_state_root(paths.workspace_root.parent().unwrap().join("state"))
        .with_model("local")
}

#[tokio::test]
async fn only_the_selected_history_receives_a_real_turn_and_continuation() {
    let home = TempDir::new().unwrap();
    let cassette = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/cassettes/openai_compat/message_conversion.jsonl");
    let server = MockCassetteServer::start(cassette).await;
    let base = setup(&home, server.base_url());
    let a = selected(&base, "alpha");
    let b = selected(&base, "beta");
    let ordinary = Runtime::build(options(&base)).await.unwrap();
    let alpha = Runtime::build(options(&a)).await.unwrap();
    let beta = Runtime::build(options(&b)).await.unwrap();
    assert_eq!(alpha.db_path, a.data_dir.join("history/alpha.db"));
    assert_eq!(alpha.db_path, database_path(&a));
    assert_ne!(alpha.db_path, ordinary.db_path);
    assert_ne!(alpha.db_path, beta.db_path);
    let session = alpha
        .repository
        .create_session(&NewSession::new(&alpha.workspace_key, "local").with_title("Selected chat"))
        .unwrap();
    let response = alpha
        .runner_for(&session)
        .run_turn("test local history")
        .await
        .unwrap();
    assert_eq!(response.final_text.as_deref(), Some("Conversion OK"));
    assert_eq!(server.request_count(), 1);
    assert_eq!(server.remaining_turns(), 0);
    let requests = server.recorded_requests();
    let sent = &requests[0];
    assert_eq!(sent.method, "POST");
    assert!(sent.path.ends_with("/chat/completions"));
    assert_eq!(sent.header("authorization"), Some("Bearer test-local-only"));
    assert_eq!(sent.json()["model"], "local");
    assert!(sent.body.contains("test local history"));
    assert!(!sent.body.contains("alpha.db"));
    assert!(ordinary.repository.list_sessions().unwrap().is_empty());
    assert!(beta.repository.get_session(session.id).unwrap().is_none());
    let continued = Runtime::build(
        options(&a)
            .with_repository(alpha.repository.clone())
            .with_snapshot_manager(alpha.snapshot_manager.clone()),
    )
    .await
    .unwrap();
    assert_eq!(
        continued
            .repository
            .load_messages(session.id)
            .unwrap()
            .len(),
        2
    );
    for rt in [continued, alpha, beta, ordinary] {
        rt.shutdown().await;
    }
    let loaded = SqliteRepository::open_existing(database_path(&a))
        .unwrap()
        .unwrap();
    let resumed = Runtime::build(options(&a).with_repository(loaded))
        .await
        .unwrap();
    assert_eq!(
        resumed.repository.load_messages(session.id).unwrap().len(),
        2
    );
    assert_eq!(server.request_count(), 1);
    resumed.shutdown().await;
    server.shutdown().await;
}

#[tokio::test]
async fn alternate_history_never_grants_a_copied_approval_and_honors_live_revocation() {
    let home = TempDir::new().unwrap();
    let base = setup(&home, "http://127.0.0.1:1");
    let a = selected(&base, "alpha");
    let key = normalize_path(&a.workspace_root);
    let central = SqliteRepository::open_history(database_path(&base)).unwrap();
    central.upsert_approval(&key, Shell, "*", Deny).unwrap();
    central.upsert_approval(&key, Shell, "list", Allow).unwrap();
    let other = SqliteRepository::open_history(database_path(&a)).unwrap();
    other.upsert_approval(&key, Shell, "*", Allow).unwrap();
    let rt = Runtime::build(options(&a)).await.unwrap();
    assert_eq!(rt.permission_engine.evaluate(Shell, "echo"), Deny);
    assert_eq!(rt.permission_engine.evaluate(Shell, "list"), Allow);
    central.delete_approval(&key, Shell, "list").unwrap();
    assert_eq!(rt.permission_engine.evaluate(Shell, "list"), Deny);
    rt.repository
        .upsert_approval(&key, Shell, "read", Allow)
        .unwrap();
    assert_eq!(
        central.approval_effect(&key, Shell, "read").unwrap(),
        Some(Allow)
    );
    assert_eq!(other.approval_effect(&key, Shell, "read").unwrap(), None);
    assert_eq!(
        other.approval_effect(&key, Shell, "*").unwrap(),
        Some(Allow)
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn reject_mixed_or_unowned_handles_before_turn_setup() {
    let home = TempDir::new().unwrap();
    let base = setup(&home, "http://127.0.0.1:1");
    let a = selected(&base, "alpha");
    let b = selected(&base, "beta");
    let rt = Runtime::build(options(&a)).await.unwrap();
    for paths in [&base, &b] {
        let crossed = options(paths)
            .with_repository(rt.repository.clone())
            .with_snapshot_manager(rt.snapshot_manager.clone());
        assert!(Runtime::build(crossed).await.is_err());
    }
    assert!(!database_path(&b).exists());
    let beta = Runtime::build(options(&b)).await.unwrap();
    assert!(Runtime::build(
        options(&a)
            .with_repository(rt.repository.clone())
            .with_snapshot_manager(beta.snapshot_manager.clone())
    )
    .await
    .is_err());
    assert!(Runtime::build(
        options(&a).with_repository(SqliteRepository::open_in_memory().unwrap())
    )
    .await
    .is_err());
    let unbound = SqliteRepository::open_existing(database_path(&a))
        .unwrap()
        .unwrap();
    assert!(Runtime::build(options(&a).with_repository(unbound.clone()))
        .await
        .is_err());
    assert!(Runtime::build(options(&base).with_repository(unbound))
        .await
        .is_err());
    rt.shutdown().await;
    beta.shutdown().await;
}

#[tokio::test]
async fn reject_a_project_owned_profile_or_an_unrecognized_approval_authority_before_reuse() {
    let home = TempDir::new().unwrap();
    let base = setup(&home, "http://127.0.0.1:1");
    let mut paths = selected(&base, "alpha");
    paths.data_dir = base.workspace_root.join("private/opencode-rs");
    assert!(Runtime::build(options(&paths)).await.is_err());
    assert!(!paths.data_dir.exists());
    let selected = selected(&base, "real");
    let ordinary = base.approval_database_path();
    fs::write(&ordinary, "unrelated private data").unwrap();
    let Err(error) = Runtime::build(options(&selected)).await else {
        panic!("invalid approval store accepted")
    };
    assert!(!error.to_string().contains("unrelated private data"));
    assert_eq!(fs::read(&ordinary).unwrap(), b"unrelated private data");
}

#[tokio::test]
async fn named_tool_output_and_artifact_readers_share_only_the_selected_directory() {
    use opencode_core::{permission::engine::PermissionMode, AgentMode, EventBus, ToolContext};
    use opencode_tools::file_tracker::InMemoryFileTracker;
    use std::sync::Arc;
    use uuid::Uuid;
    let home = TempDir::new().unwrap();
    let base = setup(&home, "http://127.0.0.1:1");
    fs::write(
        &base.global_config,
        "default_model = \"local\"\nlocal_artifacts = true\n",
    )
    .unwrap();
    let alpha = selected(&base, "alpha");
    let beta = selected(&base, "beta");
    let runtime = Runtime::build(options(&alpha).with_permission_mode(PermissionMode::AutoApprove))
        .await
        .unwrap();
    let row = runtime.create_session().unwrap();
    let data = alpha.data_dir.join("history-state/alpha");
    let runner = runtime.runner_for(&row);
    assert_eq!(
        runner.config().tool_output_dir,
        Some(data.join("tool-outputs"))
    );
    let tool = runtime
        .tools
        .iter()
        .find(|t| t.name() == "artifact")
        .unwrap();
    let ctx = ToolContext {
        session_id: row.id,
        message_id: Uuid::new_v4(),
        call_id: "save".into(),
        workspace_root: runtime.workspace_root.clone(),
        working_dir: runtime.workspace_root.clone(),
        agent_mode: AgentMode::Build,
        cancel: Default::default(),
        file_tracker: Arc::new(InMemoryFileTracker::new()),
        snapshots: Arc::new(runtime.snapshot_manager.clone()),
        lsp_client: None,
        permission_requester: runtime.permission_requester.clone(),
        events: EventBus::default(),
    };
    let output=tool.execute(serde_json::json!({"action":"create","title":"Research","files":{"notes.md":"local data"}}),&ctx).await.unwrap();
    let id = output.metadata["artifact"]["id"].as_str().unwrap();
    let read =
        |paths: &ConfigPaths| opencode_tui::runtime::artifacts::store(paths, &alpha.workspace_root);
    assert_eq!(
        runtime
            .artifact_store()
            .read(row.id, id, None)
            .unwrap()
            .files["notes.md"],
        "local data"
    );
    assert_eq!(read(&alpha).list(row.id).unwrap().len(), 1);
    assert!(read(&base).list(row.id).unwrap().is_empty());
    assert!(read(&beta).list(row.id).unwrap().is_empty());
    assert!(data.join("artifacts").is_dir());
    assert!(!base.data_dir.join("artifacts").exists());
    assert!(!base.data_dir.join("history-state/beta").exists());
    runtime.shutdown().await;
}
