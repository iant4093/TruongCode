//! T107: desktop env-secret tests — AppRuntime methods against the real
//! `0600` file store, real `bash`/`read` tools through the live runtime tool
//! list (store-backed provider, injected at spawn, redacted before the model),
//! workspace switching/isolation, corrupt-store behaviour, and the Tauri IPC
//! wire shape (camelCase args, snake_case DTOs, metadata-only responses).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use opencode_core::agent::{AllowAllPermissionRequester, NoopFileTracker, NoopSnapshotManager};
use opencode_core::event::{AgentEvent, EventBus};
use opencode_core::mode::AgentMode;
use opencode_core::tool::ToolContext;
use opencode_integrations::config::ConfigPaths;
use opencode_integrations::env_secrets::EnvSecretStore;
use serde_json::{json, Value};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    get_ipc_response, mock_builder, mock_context, noop_assets, MockRuntime, INVOKE_KEY,
};
use tauri::webview::InvokeRequest;
use tauri::WebviewWindowBuilder;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::{AppRuntime, DesktopOptions};
use crate::bridge::EventSink;
use crate::dto::EnvSecretInputDto;

const TEST_API_KEY_ENV: &str = "TRUONGCODE_T107_TEST_API_KEY";
const TEST_MODEL: &str = "t107-test-model";
const TEST_KEY: &str = "t107-desktop-test-key";

struct NullSink;

impl EventSink for NullSink {
    fn emit(&self, _event: &AgentEvent) {}
}

/// Temp workspace A + B, shared config/data/state roots, a local-catalog
/// model (base URL points at an unused loopback port: no provider call is made
/// by these tests), seeded auth and project config.
struct SecretFixture {
    _root: TempDir,
    workspace_a: PathBuf,
    workspace_b: PathBuf,
    paths: ConfigPaths,
    state_root: PathBuf,
}

impl SecretFixture {
    fn new() -> Self {
        let root = TempDir::new().expect("create temp root");
        let workspace_a = root.path().join("workspace-a");
        let workspace_b = root.path().join("workspace-b");
        let config_home = root.path().join("config-home");
        let data_home = root.path().join("data-home");
        let state_root = root.path().join("state-home");
        for dir in [
            &workspace_a,
            &workspace_b,
            &config_home,
            &data_home,
            &state_root,
        ] {
            std::fs::create_dir_all(dir).expect("create temp directory");
        }
        let models_path = root.path().join("models.toml");
        let catalog = format!(
            "[[providers]]\n\
             id = \"anthropic\"\n\
             kind = \"anthropic\"\n\
             base_url = \"http://127.0.0.1:9\"\n\
             api_key_env = \"{TEST_API_KEY_ENV}\"\n\n\
             [[models]]\n\
             id = \"{TEST_MODEL}\"\n\
             provider = \"anthropic\"\n\
             context_window = 200000\n\
             max_output = 16384\n\
             supports_thinking = false\n\
             supports_caching = false\n\
             input_cost_per_mtok = 1.0\n\
             output_cost_per_mtok = 2.0\n"
        );
        std::fs::write(&models_path, catalog).expect("write models.toml");
        for workspace in [&workspace_a, &workspace_b] {
            std::fs::write(
                workspace.join("opencode.toml"),
                format!("default_model = \"{TEST_MODEL}\"\n\n[agents.build]\nmodel = \"{TEST_MODEL}\"\n"),
            )
            .expect("write project config");
        }
        let paths = ConfigPaths::from_roots(&config_home, &data_home, &workspace_a)
            .with_model_catalog(&models_path);
        paths
            .auth_store()
            .save_api_key("anthropic", TEST_KEY)
            .expect("seed temp auth");
        Self {
            _root: root,
            workspace_a,
            workspace_b,
            paths,
            state_root,
        }
    }

    fn options(&self) -> DesktopOptions {
        DesktopOptions::for_workspace(&self.workspace_a)
            .with_paths(self.paths.clone())
            .with_state_root(&self.state_root)
    }

    fn canonical_a(&self) -> PathBuf {
        opencode_tui::runtime::canonicalize_workspace(&self.workspace_a)
            .expect("canonical workspace a")
    }

    fn canonical_b(&self) -> PathBuf {
        opencode_tui::runtime::canonicalize_workspace(&self.workspace_b)
            .expect("canonical workspace b")
    }
}

async fn start(fixture: &SecretFixture) -> Arc<AppRuntime> {
    AppRuntime::start(fixture.options(), Arc::new(NullSink)).await
}

/// Produce output in the child, including the actual injected value. The
/// redactor must mask it in captured output and every downstream consumer.
/// Only fixed test labels and variable names appear in the command itself.
pub(crate) fn secret_length_command(label: &str, name: &str) -> String {
    #[cfg(windows)]
    {
        crate::tests::test_powershell(&format!(
            "[Console]::WriteLine('{label}=' + $env:{name}.Length); [Console]::WriteLine($env:{name})"
        ))
    }
    #[cfg(not(windows))]
    {
        format!(r#"printf '{label}=%s\n' "${{#{name}}}"; printenv {name}"#)
    }
}

fn secret_values_command(fields: &[(&str, &str)]) -> String {
    let script = fields.iter().map(|(label, name)| {
        #[cfg(windows)]
        {
            format!(
                "$value = $env:{name}; if ($null -eq $value) {{ $value = 'unset' }}; [Console]::WriteLine('{label}=' + $value)"
            )
        }
        #[cfg(not(windows))]
        {
            format!(r#"printf '{label}=%s\n' "${{{name}-unset}}""#)
        }
    }).collect::<Vec<_>>().join("; ");
    #[cfg(windows)]
    let script = crate::tests::test_powershell(&script);
    script
}

fn tool_context(workspace: &Path, session: Uuid) -> ToolContext {
    ToolContext {
        session_id: session,
        message_id: Uuid::new_v4(),
        call_id: "t107-desktop-test".to_owned(),
        workspace_root: workspace.to_path_buf(),
        working_dir: workspace.to_path_buf(),
        agent_mode: AgentMode::Build,
        cancel: CancellationToken::new(),
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: Arc::new(AllowAllPermissionRequester),
        events: EventBus::default(),
    }
}

fn project_input(name: &str, value: &str, workspace_path: Option<&str>) -> EnvSecretInputDto {
    EnvSecretInputDto {
        name: name.to_owned(),
        value: value.to_owned(),
        scope: "project".to_owned(),
        workspace_path: workspace_path.map(ToOwned::to_owned),
    }
}

fn global_input(name: &str, value: &str) -> EnvSecretInputDto {
    EnvSecretInputDto {
        name: name.to_owned(),
        value: value.to_owned(),
        scope: "global".to_owned(),
        workspace_path: None,
    }
}

fn row_names(rows: &[crate::dto::EnvSecretDto]) -> Vec<&str> {
    rows.iter().map(|row| row.name.as_str()).collect()
}

/// Assert a serialized IPC payload contains none of `secrets` and no `value`
/// field.
fn assert_no_secret(payload: &Value, secrets: &[&str]) {
    let text = serde_json::to_string(payload).expect("serialize payload");
    for secret in secrets {
        assert!(
            !text.contains(secret),
            "secret leaked in IPC payload: {text}"
        );
    }
    fn has_value_key(value: &Value) -> bool {
        match value {
            Value::Object(map) => map.contains_key("value") || map.values().any(has_value_key),
            Value::Array(items) => items.iter().any(has_value_key),
            _ => false,
        }
    }
    assert!(
        !has_value_key(payload),
        "IPC payload has a value field: {text}"
    );
}

#[cfg(unix)]
fn file_mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777
}

// ---------------------------------------------------------------------------
// AppRuntime metadata API + store
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_set_rotate_remove_are_metadata_only_and_write_a_0600_store() {
    let fixture = SecretFixture::new();
    let app = start(&fixture).await;
    let secret = "t107-project-secret-VALUE-111";
    let rotated = "t107-rotated-secret-VALUE-222";
    let global = "t107-global-secret-VALUE-333";

    // Empty initial list, scoped to the active workspace.
    let initial = app.list_env_secrets().await.expect("initial list");
    assert_eq!(initial.workspace_name, "workspace-a");
    assert_eq!(
        initial.workspace_path,
        opencode_core::normalize_path(&fixture.canonical_a())
    );
    assert!(initial.global.is_empty());
    assert!(initial.project.is_empty());
    assert_eq!(initial.max_per_scope, 100);
    assert_no_secret(&serde_json::to_value(&initial).expect("json"), &[secret]);

    // Create (project scope, guarded by the active workspace path from the UI).
    let created = app
        .set_env_secret(project_input(
            "DEPLOY_TOKEN",
            secret,
            Some(&initial.workspace_path),
        ))
        .await
        .expect("set project secret");
    assert_eq!(row_names(&created.project), vec!["DEPLOY_TOKEN"]);
    assert_eq!(created.project[0].scope, "project");
    assert!(created.project[0].updated_at > 0);
    assert!(created.global.is_empty());
    let created_json = serde_json::to_value(&created).expect("json");
    assert_no_secret(&created_json, &[secret]);
    let row_json = created_json["project"][0].as_object().expect("row object");
    let mut keys: Vec<&str> = row_json.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["name", "scope", "updated_at"]);

    // The store file is private (dir 0700, file 0600) and holds the value.
    let store_path = fixture.paths.secrets_file();
    assert_eq!(store_path, fixture.paths.data_dir.join("secrets.json"));
    let raw = std::fs::read_to_string(&store_path).expect("read store");
    assert!(raw.contains(secret));
    #[cfg(unix)]
    {
        assert_eq!(file_mode(&store_path), 0o600);
        assert_eq!(file_mode(store_path.parent().expect("data dir")), 0o700);
    }

    // List returns metadata only (never the value) and the same row.
    let listed = app.list_env_secrets().await.expect("list after set");
    assert_eq!(row_names(&listed.project), vec!["DEPLOY_TOKEN"]);
    assert_no_secret(&serde_json::to_value(&listed).expect("json"), &[secret]);

    // Rotate: same name/scope, one row, new value, updated_at moves forward.
    let rotated_overview = app
        .set_env_secret(project_input("DEPLOY_TOKEN", rotated, None))
        .await
        .expect("rotate project secret");
    assert_eq!(row_names(&rotated_overview.project), vec!["DEPLOY_TOKEN"]);
    assert!(rotated_overview.project[0].updated_at >= created.project[0].updated_at);
    assert_no_secret(
        &serde_json::to_value(&rotated_overview).expect("json"),
        &[rotated],
    );
    let store = EnvSecretStore::from_paths(&fixture.paths);
    let resolved = store
        .resolve(&fixture.canonical_a())
        .expect("resolve store");
    assert_eq!(
        resolved.get("DEPLOY_TOKEN").map(String::as_str),
        Some(rotated)
    );
    assert!(!std::fs::read_to_string(&store_path)
        .expect("read store")
        .contains(secret));

    // Global scope is separate from the project scope.
    let with_global = app
        .set_env_secret(global_input("GLOBAL_TOKEN", global))
        .await
        .expect("set global secret");
    assert_eq!(row_names(&with_global.global), vec!["GLOBAL_TOKEN"]);
    assert_eq!(row_names(&with_global.project), vec!["DEPLOY_TOKEN"]);
    assert_no_secret(
        &serde_json::to_value(&with_global).expect("json"),
        &[rotated, global],
    );

    // Remove is idempotent and returns refreshed metadata.
    let after_remove = app
        .remove_env_secret("DEPLOY_TOKEN", "project", Some(&with_global.workspace_path))
        .await
        .expect("remove project secret");
    assert!(after_remove.project.is_empty());
    assert_eq!(row_names(&after_remove.global), vec!["GLOBAL_TOKEN"]);
    let again = app
        .remove_env_secret("DEPLOY_TOKEN", "project", None)
        .await
        .expect("idempotent remove");
    assert!(again.project.is_empty());
    let after_global = app
        .remove_env_secret("GLOBAL_TOKEN", "global", None)
        .await
        .expect("remove global secret");
    assert!(after_global.global.is_empty());
    assert!(after_global.project.is_empty());
    assert_no_secret(
        &serde_json::to_value(&after_global).expect("json"),
        &[rotated, global],
    );

    // Validation errors are clean and never echo the value.
    let invalid_name = app
        .set_env_secret(project_input("bad name", secret, None))
        .await
        .expect_err("invalid name");
    assert!(
        invalid_name.contains("invalid secret name"),
        "{invalid_name}"
    );
    assert!(!invalid_name.contains(secret));

    let reserved = app
        .set_env_secret(project_input("PATH", secret, None))
        .await
        .expect_err("reserved name");
    assert!(reserved.contains("reserved"), "{reserved}");
    assert!(!reserved.contains(secret));

    let empty_value = app
        .set_env_secret(project_input("GOOD_NAME", "", None))
        .await
        .expect_err("empty value");
    assert!(empty_value.contains("invalid value"), "{empty_value}");
    assert!(!empty_value.contains(secret));

    let huge = format!("v{}", "x".repeat(16 * 1024));
    let too_large = app
        .set_env_secret(project_input("GOOD_NAME", &huge, None))
        .await
        .expect_err("oversized value");
    assert!(too_large.contains("too large"), "{too_large}");
    assert!(!too_large.contains(&huge));

    let unknown_scope = app
        .set_env_secret(EnvSecretInputDto {
            name: "GOOD_NAME".to_owned(),
            value: secret.to_owned(),
            scope: "vault".to_owned(),
            workspace_path: None,
        })
        .await
        .expect_err("unknown scope");
    assert!(
        unknown_scope.contains("unknown env secret scope"),
        "{unknown_scope}"
    );
    assert!(!unknown_scope.contains(secret));

    let bad_remove_scope = app
        .remove_env_secret("GOOD_NAME", "vault", None)
        .await
        .expect_err("unknown remove scope");
    assert!(bad_remove_scope.contains("unknown env secret scope"));

    // A path guard for another workspace is refused before touching the store.
    let other = foreign_workspace_path(&fixture);
    let mismatched = app
        .set_env_secret(project_input("GOOD_NAME", secret, Some(&other)))
        .await
        .expect_err("foreign workspace guard");
    assert!(mismatched.contains("active workspace"), "{mismatched}");
    assert!(!mismatched.contains(secret));
    let mismatched_remove = app
        .remove_env_secret("GLOBAL_TOKEN", "global", Some(&other))
        .await
        .expect_err("foreign workspace guard on remove");
    assert!(mismatched_remove.contains("active workspace"));
    let blank = app
        .set_env_secret(project_input("GOOD_NAME", secret, Some("   ")))
        .await
        .expect_err("blank workspace guard");
    assert!(blank.contains("workspace path cannot be empty"));
    assert!(app
        .list_env_secrets()
        .await
        .expect("list")
        .project
        .is_empty());

    app.shutdown().await;
}

fn foreign_workspace_path(fixture: &SecretFixture) -> String {
    opencode_core::normalize_path(&fixture.canonical_b())
}

// ---------------------------------------------------------------------------
// Real bash / read tools through the live runtime wiring
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn next_bash_spawn_and_read_results_use_and_redact_new_secrets_without_restart() {
    let fixture = SecretFixture::new();
    let app = start(&fixture).await;
    let workspace = app.active_workspace_root().await.expect("active workspace");
    let session = Uuid::new_v4();
    let ctx = tool_context(&workspace, session);
    let bash = app
        .active_tool("bash")
        .await
        .expect("bash tool on the live runtime");
    let read = app
        .active_tool("read")
        .await
        .expect("read tool on the live runtime");
    let secret_one = "t107-live-secret-ONE-1234";
    let secret_two = "t107-rotated-live-secret-TWO-567890";

    // Before any secret exists the variable is simply not set.
    let before = bash
        .execute(
            json!({ "command": secret_values_command(&[("pre", "T107_LIVE_TOKEN")]) }),
            &ctx,
        )
        .await
        .expect("bash before secret");
    assert!(
        before.content.contains("pre=unset"),
        "content:\n{}",
        before.content
    );

    // Set a project secret: the very next spawn sees it (no runtime rebuild).
    let overview = app
        .set_env_secret(project_input("T107_LIVE_TOKEN", secret_one, None))
        .await
        .expect("set secret");
    assert_eq!(row_names(&overview.project), vec!["T107_LIVE_TOKEN"]);
    let first = bash
        .execute(
            json!({
                "command": secret_length_command("len", "T107_LIVE_TOKEN")
            }),
            &ctx,
        )
        .await
        .expect("bash with secret");
    assert!(
        first.content.contains(&format!("len={}", secret_one.len())),
        "content:\n{}",
        first.content
    );
    assert!(first.content.contains("***"), "content:\n{}", first.content);
    assert!(
        !first.content.contains(secret_one),
        "secret leaked:\n{}",
        first.content
    );

    // Rotate: the next spawn receives the new value and the old value no
    // longer appears; neither value can leak through output.
    app.set_env_secret(project_input("T107_LIVE_TOKEN", secret_two, None))
        .await
        .expect("rotate secret");
    let second = bash
        .execute(
            json!({
                "command": secret_length_command("len", "T107_LIVE_TOKEN")
            }),
            &ctx,
        )
        .await
        .expect("bash after rotate");
    assert!(
        second
            .content
            .contains(&format!("len={}", secret_two.len())),
        "content:\n{}",
        second.content
    );
    assert!(
        second.content.contains("***"),
        "content:\n{}",
        second.content
    );
    assert!(
        !second.content.contains(secret_one),
        "old secret leaked:\n{}",
        second.content
    );
    assert!(
        !second.content.contains(secret_two),
        "new secret leaked:\n{}",
        second.content
    );

    // Every tool result is redacted too: read a workspace file that contains
    // the current secret (the live runtime wraps tools in RedactingTool).
    std::fs::write(
        workspace.join("leaky-notes.txt"),
        format!("api: {secret_two}\nordinary line\n"),
    )
    .expect("write fixture");
    let read_output = read
        .execute(json!({ "path": "leaky-notes.txt" }), &ctx)
        .await
        .expect("read leaky file");
    assert!(
        read_output.content.contains("api: ***"),
        "content:\n{}",
        read_output.content
    );
    assert!(
        !read_output.content.contains(secret_two),
        "read leaked:\n{}",
        read_output.content
    );
    assert!(read_output.content.contains("ordinary line"));

    // A background shell spawned after the rotation also sees + redacts the
    // current value (bash { background: true } is the same tool).
    let spawn = bash
        .execute(
            json!({
                "command": secret_length_command("bg", "T107_LIVE_TOKEN"),
                "background": true
            }),
            &ctx,
        )
        .await
        .expect("background spawn");
    let shell_id = spawn
        .content
        .lines()
        .find_map(|line| line.strip_prefix("Shell ID: "))
        .expect("shell id")
        .trim()
        .to_owned();
    let output_tool = app
        .active_tool("bash_output")
        .await
        .expect("bash_output on the live runtime");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let final_content = loop {
        let tail = output_tool
            .execute(json!({ "shell_id": shell_id, "wait_ms": 300 }), &ctx)
            .await
            .expect("bash_output");
        if tail.content.contains("Status: exited") {
            break tail.content;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "background shell did not finish:\n{}",
            tail.content
        );
    };
    assert!(
        final_content.contains(&format!("bg={}", secret_two.len())),
        "bg output:\n{final_content}"
    );
    assert!(final_content.contains("***"), "bg output:\n{final_content}");
    assert!(
        !final_content.contains(secret_two),
        "bg leaked:\n{final_content}"
    );

    // Removing the secret makes the next spawn see it unset again.
    app.remove_env_secret("T107_LIVE_TOKEN", "project", None)
        .await
        .expect("remove secret");
    let after = bash
        .execute(
            json!({ "command": secret_values_command(&[("after", "T107_LIVE_TOKEN")]) }),
            &ctx,
        )
        .await
        .expect("bash after remove");
    assert!(
        after.content.contains("after=unset"),
        "content:\n{}",
        after.content
    );
    assert!(!after.content.contains(secret_one));
    assert!(!after.content.contains(secret_two));

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Workspace isolation + switching
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_secrets_are_isolated_per_workspace_while_global_applies_everywhere() {
    let fixture = SecretFixture::new();
    let app = start(&fixture).await;
    let workspace_a = app.active_workspace_root().await.expect("workspace a");
    let a_only = "t107-workspace-a-only-secret-11";
    let b_only = "t107-workspace-b-only-secret-22";
    let global = "t107-global-everywhere-secret-33";

    let overview = app
        .set_env_secret(project_input("A_ONLY_TOKEN", a_only, None))
        .await
        .expect("set A project secret");
    assert_eq!(row_names(&overview.project), vec!["A_ONLY_TOKEN"]);
    app.set_env_secret(global_input("GLOBAL_TOKEN", global))
        .await
        .expect("set global secret");

    let ctx_a = tool_context(&workspace_a, Uuid::new_v4());
    let bash_a = app.active_tool("bash").await.expect("bash in A");
    let in_a = bash_a
        .execute(
            json!({
                "command": secret_values_command(&[("a", "A_ONLY_TOKEN"), ("b", "B_ONLY_TOKEN"), ("g", "GLOBAL_TOKEN")])
            }),
            &ctx_a,
        )
        .await
        .expect("bash in A");
    assert!(
        in_a.content.contains(&format!("a={}", "***")),
        "content:\n{}",
        in_a.content
    );
    assert!(
        in_a.content.contains("b=unset"),
        "content:\n{}",
        in_a.content
    );
    assert!(in_a.content.contains("g=***"), "content:\n{}", in_a.content);
    assert!(!in_a.content.contains(a_only));
    assert!(!in_a.content.contains(global));

    // Switch the active workspace to B. A's project secret must not be listed,
    // resolved or injected there; the global secret is shared.
    app.open_workspace(fixture.workspace_b.to_str().expect("workspace b path"))
        .await
        .expect("open workspace B");
    let workspace_b = app.active_workspace_root().await.expect("workspace b");
    assert_eq!(
        opencode_core::normalize_path(&workspace_b),
        opencode_core::normalize_path(&fixture.canonical_b())
    );
    let listed_b = app.list_env_secrets().await.expect("list in B");
    assert_eq!(listed_b.workspace_name, "workspace-b");
    assert!(
        listed_b.project.is_empty(),
        "B project scope is empty: {:?}",
        listed_b.project
    );
    assert_eq!(row_names(&listed_b.global), vec!["GLOBAL_TOKEN"]);
    assert_no_secret(
        &serde_json::to_value(&listed_b).expect("json"),
        &[a_only, b_only, global],
    );

    // The previous workspace path is no longer accepted as an edit guard.
    let guard_a = app
        .set_env_secret(project_input(
            "NEW_IN_A",
            a_only,
            Some(&opencode_core::normalize_path(&fixture.canonical_a())),
        ))
        .await
        .expect_err("A is not the active workspace anymore");
    assert!(guard_a.contains("active workspace"), "{guard_a}");
    assert!(
        app.list_env_secrets()
            .await
            .expect("list in B")
            .project
            .is_empty(),
        "a refused guard must not write anything"
    );

    let ctx_b = tool_context(&workspace_b, Uuid::new_v4());
    let bash_b = app.active_tool("bash").await.expect("bash in B");
    let in_b = bash_b
        .execute(
            json!({
                "command": secret_values_command(&[("a", "A_ONLY_TOKEN"), ("g", "GLOBAL_TOKEN")])
            }),
            &ctx_b,
        )
        .await
        .expect("bash in B");
    assert!(
        in_b.content.contains("a=unset"),
        "content:\n{}",
        in_b.content
    );
    assert!(in_b.content.contains("g=***"), "content:\n{}", in_b.content);
    assert!(!in_b.content.contains(a_only));
    assert!(!in_b.content.contains(global));

    // Set a B project secret; it is listed and injected only in B.
    let overview_b = app
        .set_env_secret(project_input("B_ONLY_TOKEN", b_only, None))
        .await
        .expect("set B project secret");
    assert_eq!(row_names(&overview_b.project), vec!["B_ONLY_TOKEN"]);
    assert_eq!(row_names(&overview_b.global), vec!["GLOBAL_TOKEN"]);
    let in_b2 = bash_b
        .execute(
            json!({ "command": secret_values_command(&[("b", "B_ONLY_TOKEN")]) }),
            &ctx_b,
        )
        .await
        .expect("bash in B with B secret");
    assert!(
        in_b2.content.contains("b=***"),
        "content:\n{}",
        in_b2.content
    );
    assert!(!in_b2.content.contains(b_only));

    // Switch back to A: A's project secret is still there, B's is not.
    app.open_workspace(fixture.workspace_a.to_str().expect("workspace a path"))
        .await
        .expect("open workspace A");
    let listed_a = app.list_env_secrets().await.expect("list in A");
    assert_eq!(row_names(&listed_a.project), vec!["A_ONLY_TOKEN"]);
    assert_eq!(row_names(&listed_a.global), vec!["GLOBAL_TOKEN"]);
    let workspace_a_again = app
        .active_workspace_root()
        .await
        .expect("workspace a again");
    let bash_a_again = app.active_tool("bash").await.expect("bash in A again");
    let in_a_again = bash_a_again
        .execute(
            json!({
                "command": secret_values_command(&[("a", "A_ONLY_TOKEN"), ("b", "B_ONLY_TOKEN")])
            }),
            &tool_context(&workspace_a_again, Uuid::new_v4()),
        )
        .await
        .expect("bash in A again");
    assert!(
        in_a_again.content.contains("a=***"),
        "content:\n{}",
        in_a_again.content
    );
    assert!(
        in_a_again.content.contains("b=unset"),
        "content:\n{}",
        in_a_again.content
    );
    assert!(!in_a_again.content.contains(a_only));
    assert!(!in_a_again.content.contains(b_only));

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Corrupt store
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn corrupt_store_is_a_clean_error_never_overwritten_and_blocks_shell_injection() {
    let fixture = SecretFixture::new();
    let app = start(&fixture).await;
    let workspace = app.active_workspace_root().await.expect("active workspace");
    let store_path = fixture.paths.secrets_file();
    std::fs::create_dir_all(store_path.parent().expect("data dir")).expect("data dir");
    let corrupt =
        r#"{"version":1,"global":{"LEAKY":{"value":"corrupt-store-secret-value","updated_at":1}}"#;
    std::fs::write(&store_path, corrupt).expect("write corrupt store");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&store_path, std::fs::Permissions::from_mode(0o600))
            .expect("0600");
    }

    let listed = app
        .list_env_secrets()
        .await
        .expect_err("corrupt list fails");
    assert!(listed.contains("unreadable or corrupt"), "{listed}");
    assert!(!listed.contains("corrupt-store-secret-value"), "{listed}");

    let set = app
        .set_env_secret(project_input("GOOD_NAME", "valid-secret-123", None))
        .await
        .expect_err("corrupt set fails");
    assert!(set.contains("unreadable or corrupt"), "{set}");
    assert!(!set.contains("valid-secret-123"), "{set}");
    let removed = app
        .remove_env_secret("LEAKY", "global", None)
        .await
        .expect_err("corrupt remove fails");
    assert!(removed.contains("unreadable or corrupt"), "{removed}");

    // The corrupt store was never wiped or rewritten.
    assert_eq!(
        std::fs::read_to_string(&store_path).expect("still there"),
        corrupt
    );

    // No command may run with a corrupt store. Ordinary file reads remain
    // available and must still scrub independently stored provider keys.
    let ctx = tool_context(&workspace, Uuid::new_v4());
    let bash = app.active_tool("bash").await.expect("bash tool");
    let error = bash
        .execute(json!({ "command": "echo ran > corrupt-marker.txt" }), &ctx)
        .await
        .expect_err("bash must refuse to run with a corrupt store");
    let message = error.to_string();
    assert!(message.contains("could not load env secrets"), "{message}");
    assert!(message.contains("corrupt"), "{message}");
    assert!(!workspace.join("corrupt-marker.txt").exists());
    assert_eq!(
        std::fs::read_to_string(&store_path).expect("still there"),
        corrupt
    );

    fixture
        .paths
        .auth_store()
        .save_api_key("other-provider", "rotate-me-synthetic-key")
        .expect("save extra profile");
    std::fs::write(
        workspace.join("plain.txt"),
        "plain-readable rotate-me-synthetic-key\n",
    )
    .expect("write plain file");
    let read = app.active_tool("read").await.expect("read tool");
    let plain = read
        .execute(json!({ "path": "plain.txt" }), &ctx)
        .await
        .expect("read still works with a corrupt store");
    assert!(plain.content.contains("plain-readable"));
    assert!(plain.content.contains("plain-readable ***"));
    assert!(!plain.content.contains("rotate-me-synthetic-key"));

    // Once the user removes the corrupt file the store works again.
    std::fs::remove_file(&store_path).expect("remove corrupt store");
    assert!(app
        .list_env_secrets()
        .await
        .expect("list after repair")
        .project
        .is_empty());
    app.set_env_secret(project_input("GOOD_NAME", "valid-secret-123", None))
        .await
        .expect("set after repair");
    let ok = bash
        .execute(
            json!({ "command": secret_length_command("len", "GOOD_NAME") }),
            &ctx,
        )
        .await
        .expect("bash after repair");
    assert!(ok.content.contains("len=16"), "content:\n{}", ok.content);
    assert!(ok.content.contains("***"), "content:\n{}", ok.content);
    assert!(!ok.content.contains("valid-secret-123"));

    app.shutdown().await;
}

// ---------------------------------------------------------------------------
// Tauri IPC wire shape
// ---------------------------------------------------------------------------

fn mock_context_with_updater_plugin() -> tauri::Context<MockRuntime> {
    let mut context = mock_context(noop_assets());
    context
        .config_mut()
        .plugins
        .0
        .insert("updater".to_owned(), json!({"pubkey": "", "endpoints": []}));
    context
}

fn invoke_ipc(
    webview: &tauri::WebviewWindow<MockRuntime>,
    command: &str,
    args: Value,
) -> Result<Value, Value> {
    let request = InvokeRequest {
        cmd: command.to_owned(),
        callback: CallbackFn(0),
        error: CallbackFn(1),
        url: if cfg!(any(windows, target_os = "android")) {
            "http://tauri.localhost".parse().expect("valid invoke url")
        } else {
            "tauri://localhost".parse().expect("valid invoke url")
        },
        body: InvokeBody::Json(args),
        headers: Default::default(),
        invoke_key: INVOKE_KEY.to_owned(),
    };
    get_ipc_response(webview, request).map(|body| {
        body.deserialize::<Value>()
            .expect("IPC response body is JSON")
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn env_secret_tauri_commands_have_the_documented_wire_shape_and_never_return_values() {
    let fixture = SecretFixture::new();
    let app = start(&fixture).await;
    let secret = "t107-ipc-secret-VALUE-abc123";
    let rotated = "t107-ipc-rotated-VALUE-def456";
    let tauri_app = crate::with_commands(mock_builder())
        .manage(Arc::clone(&app))
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let webview = WebviewWindowBuilder::new(&tauri_app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // `list_env_secrets` (no args) → snake_case metadata-only DTO.
    let initial = invoke_ipc(&webview, "list_env_secrets", json!({})).expect("list IPC");
    assert_eq!(initial["workspace_name"], "workspace-a");
    assert_eq!(
        initial["workspace_path"],
        opencode_core::normalize_path(&fixture.canonical_a())
    );
    assert_eq!(initial["global"], json!([]));
    assert_eq!(initial["project"], json!([]));
    assert_eq!(initial["max_per_scope"], 100);
    assert_no_secret(&initial, &[secret]);

    // `set_env_secret {name, value, scope, workspacePath}` — JS camelCase arg.
    let set = invoke_ipc(
        &webview,
        "set_env_secret",
        json!({
            "name": "IPC_TOKEN",
            "value": secret,
            "scope": "project",
            "workspacePath": initial["workspace_path"],
        }),
    )
    .expect("set IPC");
    assert_eq!(set["project"][0]["name"], "IPC_TOKEN");
    assert_eq!(set["project"][0]["scope"], "project");
    assert!(set["project"][0]["updated_at"].as_i64().unwrap_or(0) > 0);
    assert_eq!(set["global"], json!([]));
    assert_no_secret(&set, &[secret]);
    // The response carries only the metadata fields.
    let row = set["project"][0].as_object().expect("row object");
    let mut keys: Vec<&str> = row.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["name", "scope", "updated_at"]);

    // `list_env_secrets` never returns the value either.
    let listed = invoke_ipc(&webview, "list_env_secrets", json!({})).expect("list IPC again");
    assert_eq!(listed["project"][0]["name"], "IPC_TOKEN");
    assert_no_secret(&listed, &[secret]);

    // Rotate via IPC (null workspacePath is accepted) → refreshed metadata.
    let rotated_set = invoke_ipc(
        &webview,
        "set_env_secret",
        json!({
            "name": "IPC_TOKEN",
            "value": rotated,
            "scope": "project",
            "workspacePath": null,
        }),
    )
    .expect("rotate IPC");
    assert_eq!(rotated_set["project"].as_array().map(Vec::len), Some(1));
    assert_no_secret(&rotated_set, &[rotated]);

    // A global set through IPC and an unknown-scope / reserved-name error that
    // never echoes the secret.
    let global_set = invoke_ipc(
        &webview,
        "set_env_secret",
        json!({
            "name": "IPC_GLOBAL_TOKEN",
            "value": secret,
            "scope": "global",
            "workspacePath": null,
        }),
    )
    .expect("global set IPC");
    assert_eq!(global_set["global"][0]["name"], "IPC_GLOBAL_TOKEN");
    assert_eq!(global_set["project"][0]["name"], "IPC_TOKEN");
    assert_no_secret(&global_set, &[secret, rotated]);

    let reserved_error = invoke_ipc(
        &webview,
        "set_env_secret",
        json!({
            "name": "PATH",
            "value": secret,
            "scope": "project",
            "workspacePath": null,
        }),
    )
    .expect_err("reserved name over IPC");
    let reserved_text = reserved_error.as_str().unwrap_or_default();
    assert!(reserved_text.contains("reserved"), "{reserved_text}");
    assert!(
        !reserved_text.contains(secret),
        "error leaked the value: {reserved_text}"
    );

    let bad_scope_error = invoke_ipc(
        &webview,
        "set_env_secret",
        json!({
            "name": "GOOD_NAME",
            "value": secret,
            "scope": "vault",
            "workspacePath": null,
        }),
    )
    .expect_err("unknown scope over IPC");
    let bad_scope_text = bad_scope_error.as_str().unwrap_or_default();
    assert!(
        bad_scope_text.contains("unknown env secret scope"),
        "{bad_scope_text}"
    );
    assert!(!bad_scope_text.contains(secret));

    // `remove_env_secret {name, scope, workspacePath}` → refreshed metadata.
    let removed = invoke_ipc(
        &webview,
        "remove_env_secret",
        json!({
            "name": "IPC_TOKEN",
            "scope": "project",
            "workspacePath": global_set["workspace_path"],
        }),
    )
    .expect("remove IPC");
    assert_eq!(removed["project"], json!([]));
    assert_eq!(removed["global"][0]["name"], "IPC_GLOBAL_TOKEN");
    assert_no_secret(&removed, &[secret, rotated]);

    let removed_global = invoke_ipc(
        &webview,
        "remove_env_secret",
        json!({ "name": "IPC_GLOBAL_TOKEN", "scope": "global", "workspacePath": null }),
    )
    .expect("remove global IPC");
    assert_eq!(removed_global["global"], json!([]));
    assert_eq!(removed_global["project"], json!([]));

    // Foreign workspace guard over IPC.
    let guard_error = invoke_ipc(
        &webview,
        "set_env_secret",
        json!({
            "name": "IPC_TOKEN",
            "value": secret,
            "scope": "project",
            "workspacePath": opencode_core::normalize_path(&fixture.canonical_b()),
        }),
    )
    .expect_err("foreign workspace guard over IPC");
    let guard_text = guard_error.as_str().unwrap_or_default();
    assert!(guard_text.contains("active workspace"), "{guard_text}");
    assert!(!guard_text.contains(secret));

    app.shutdown().await;
}
