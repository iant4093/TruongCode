use super::*;
use crate::runtime::{ConfigPaths, PermissionMode, RuntimeOptions};
use opencode_core::{
    agent::AgentRunner, CompletionRequest, PermissionEffect, Provider, ProviderError,
    ProviderStream, Role, StreamChunk,
};
use opencode_integrations::env_secrets::EnvSecretScope;
use std::{
    fs,
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::TempDir;

const START: &str = "first line\noriginal tail\n";
const END: &str = "first line\nreplacement tail\n";
const FILE: &str = "docs/example.txt";

struct Script(AtomicBool);
#[async_trait::async_trait]
impl Provider for Script {
    fn name(&self) -> &str {
        "local-write-test"
    }
    async fn stream(&self, request: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        let mut frames = if !self.0.swap(true, Ordering::SeqCst) {
            assert!(request.tools.iter().any(|def| def.name == "write"));
            vec![
                StreamChunk::ToolCallStart {
                    call_id: "made".into(),
                    name: "write".into(),
                },
                StreamChunk::ToolCallArgsDelta {
                    call_id: "made".into(),
                    delta: serde_json::json!({"path":FILE,"content":END}).to_string(),
                },
            ]
        } else {
            assert_eq!(request.messages.last().unwrap().role, Role::Tool);
            assert!(!serde_json::to_string(&request.messages)
                .unwrap()
                .contains("original tail"));
            vec![StreamChunk::TextDelta("done".into())]
        };
        frames.push(StreamChunk::Done {
            stop_reason: "stop".into(),
        });
        Ok(Box::pin(futures::stream::iter(frames.into_iter().map(Ok))))
    }
}

async fn setup() -> (TempDir, Runtime, SessionRecord) {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().canonicalize().unwrap();
    let workspace = root.join("project");
    fs::create_dir_all(workspace.join("docs")).unwrap();
    fs::write(workspace.join(FILE), START).unwrap();
    let paths = ConfigPaths::from_roots(root.join("config"), root.join("state"), &workspace)
        .with_model_catalog(root.join("catalog.toml"));
    fs::write(
        root.join("catalog.toml"),
        r#"
[[providers]]
id = "anthropic"
kind = "anthropic"
base_url = "http://127.0.0.1:1"
api_key_env = "TRUONGCODE_CHANGE_OFFLINE_TEST"
[[models]]
id = "local-write"
provider = "anthropic"
context_window = 200000
max_output = 16384
input_cost_per_mtok = 0.0
output_cost_per_mtok = 0.0
"#,
    )
    .unwrap();
    fs::write(
        workspace.join("opencode.toml"),
        r#"
default_model = "local-write"
[agents.build]
model = "local-write"
[agents.explore]
model = "local-write"
[agents.plan]
model = "local-write"
"#,
    )
    .unwrap();
    let agents = workspace.join(".opencode/agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(
        agents.join("limited.md"),
        "---\nmode: primary\npermission:\n  read: deny\n---\nPrivate work.",
    )
    .unwrap();
    paths
        .auth_store()
        .save_api_key("anthropic", "offline-test-value")
        .unwrap();
    let runtime = Runtime::build(
        RuntimeOptions::new(&workspace)
            .with_paths(paths)
            .with_state_root(root.join("state"))
            .with_permission_mode(PermissionMode::AutoApprove),
    )
    .await
    .unwrap();
    let owner = runtime.create_session_with_title("Write").unwrap();
    (home, runtime, owner)
}

async fn execute(rt: &Runtime, owner: &SessionRecord) -> (SessionRecord, Vec<Message>) {
    let mut config = rt.runner_for(owner).config().clone();
    config.provider = Arc::new(Script(AtomicBool::new(false)));
    config.title_model = None;
    AgentRunner::new(config)
        .run_turn("make the edit")
        .await
        .unwrap();
    let db = &rt.repository;
    assert_eq!(
        fs::read_to_string(rt.workspace_root.join(FILE)).unwrap(),
        END
    );
    let rows = db.load_messages(owner.id).unwrap();
    assert_eq!(rows.len(), 4);
    (db.get_session(owner.id).unwrap().unwrap(), rows)
}

#[tokio::test]
async fn native_write_replays_only_while_permissions_and_owners_are_current() {
    let (_home, rt, owner) = setup().await;
    let (owner, rows) = execute(&rt, &owner).await;
    let changes = rt.saved_tool_changes(&owner, &rows);
    assert_eq!(changes.len(), 1);
    let change = &changes[0];
    assert_eq!(change.message_id, rows[1].id);
    assert_eq!(change.result_id, rows[2].id);
    assert_eq!(change.name, "write");
    assert_eq!(change.paths, [FILE]);
    assert!(change.diff.contains("-original tail\n+replacement tail"));
    assert!(rt.saved_tool_changes(&owner, &rows[2..]).is_empty());
    let repo = &rt.repository;
    assert!(rt.custom_primary_agent("limited").is_some());
    repo.set_session_agent(owner.id, Some("limited")).unwrap();
    let current = repo.get_session(owner.id).unwrap().unwrap();
    assert!(rt.saved_tool_changes(&current, &rows).is_empty());
    repo.set_session_agent(owner.id, None).unwrap();
    let current = repo.get_session(owner.id).unwrap().unwrap();
    assert_eq!(rt.saved_tool_changes(&current, &rows).len(), 1);
    for action in [
        PermissionAction::Read,
        PermissionAction::Edit,
        PermissionAction::Glob,
    ] {
        let rule = repo
            .upsert_approval(&rt.workspace_key, action, "docs", PermissionEffect::Deny)
            .unwrap();
        assert!(
            rt.saved_tool_changes(&current, &rows).is_empty(),
            "{action:?}"
        );
        repo.delete_approval_by_id(rule.id).unwrap();
    }
    assert_eq!(rt.saved_tool_changes(&current, &rows).len(), 1);
    fs::write(rt.workspace_root.join("opencode.toml"), "bad config").unwrap();
    assert!(rt.saved_tool_changes(&current, &rows).is_empty());
    rt.shutdown().await;
}

#[tokio::test]
async fn changing_a_protected_value_rechecks_existing_changes_and_never_alters_a_result() {
    let (_home, rt, owner) = setup().await;
    let (owner, rows) = execute(&rt, &owner).await;
    let store = EnvSecretStore::from_paths(&rt.loaded.paths);
    store
        .set(
            &rt.workspace_root,
            "TEST_PROTECTED",
            "original tail\nsecond value",
            EnvSecretScope::Global,
        )
        .unwrap();
    assert!(rt.saved_tool_changes(&owner, &rows).is_empty());
    assert_eq!(rt.repository.load_messages(owner.id).unwrap(), rows);
    fs::write(rt.workspace_root.join(FILE), START).unwrap();
    let second = rt.create_session_with_title("New edit").unwrap();
    let (second, rows) = execute(&rt, &second).await;
    assert!(rt
        .repository
        .saved_tool_changes(&second, &rows, rt.change_root.unwrap())
        .unwrap()
        .is_empty());
    rt.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn later_link_cannot_reveal_a_saved_change_even_inside_the_workspace() {
    let (_home, rt, owner) = setup().await;
    let (owner, rows) = execute(&rt, &owner).await;
    let folder = rt.workspace_root.join("docs");
    let moved = rt.workspace_root.join("moved");
    fs::rename(&folder, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &folder).unwrap();
    assert!(rt.saved_tool_changes(&owner, &rows).is_empty());
    rt.shutdown().await;
}
