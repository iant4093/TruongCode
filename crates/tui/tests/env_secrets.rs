//! T107: TUI/CLI env-secret tests.
//!
//! * `Runtime` (the TUI/CLI runtime) resolves the shared `secrets.json` store
//!   from its `ConfigPaths`, injects global + project secrets into foreground
//!   and background `bash`, and redacts them from shell output, `read` results
//!   and error text — with no runtime rebuild after a rotation.
//! * The real `opencode-rs` binary manages the same store through
//!   `secrets set|list|remove` (values never printed) and a headless
//!   `run --yes --json` turn receives the injected secret in the shell while
//!   the tool result sent back to the provider is redacted (`***`).
//!
//! All state lives in private temp roots; the provider is a local replay
//! cassette server (no network, no real keys).

use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::Arc;

use opencode_core::agent::{AllowAllPermissionRequester, NoopFileTracker, NoopSnapshotManager};
use opencode_core::event::EventBus;
use opencode_core::mode::AgentMode;
use opencode_core::tool::ToolContext;
use opencode_integrations::config::ConfigPaths;
use opencode_integrations::env_secrets::{EnvSecretScope, EnvSecretStore};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::process::Command as TokioCommand;
use uuid::Uuid;

use opencode_tui::runtime::{canonicalize_workspace, Runtime, RuntimeOptions};

#[cfg(windows)]
#[path = "support/windows_shell.rs"]
mod windows_shell;

const TEST_MODEL: &str = "test-model";
const TEST_API_KEY_ENV: &str = "TRUONGCODE_T107_TUI_API_KEY";
const SECRET_A: &str = "t107-tui-project-secret-AAAA";
const SECRET_GLOBAL: &str = "t107-tui-global-secret-BBBB";
const SECRET_B: &str = "t107-tui-other-workspace-CCCC";

// ---------------------------------------------------------------------------
// Runtime harness
// ---------------------------------------------------------------------------

struct TuiEnv {
    _root: TempDir,
    workspace: PathBuf,
    config_home: PathBuf,
    data_home: PathBuf,
    state_home: PathBuf,
    home: PathBuf,
    models_path: PathBuf,
    paths: ConfigPaths,
}

impl TuiEnv {
    fn new() -> Self {
        let env = Self::without_auth("workspace", "data-home");
        env.paths
            .auth_store()
            .save_api_key("anthropic", "t107-tui-test-key")
            .expect("seed auth");
        env
    }

    fn without_auth(workspace: &str, data_home: &str) -> Self {
        let root = TempDir::new().expect("temp root");
        let workspace = root.path().join(workspace);
        let config_home = root.path().join("config-home");
        let data_home = root.path().join(data_home);
        let state_home = root.path().join("state-home");
        let home = root.path().join("home");
        for dir in [&workspace, &config_home, &data_home, &state_home, &home] {
            std::fs::create_dir_all(dir).expect("temp dir");
        }
        let workspace = canonicalize_workspace(&workspace).expect("canonical workspace");
        let models_path = root.path().join("models.toml");
        std::fs::write(
            &models_path,
            format!(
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
            ),
        )
        .expect("write models.toml");
        std::fs::write(
            workspace.join("opencode.toml"),
            format!(
                "default_model = \"{TEST_MODEL}\"\n\n[agents.build]\nmodel = \"{TEST_MODEL}\"\n"
            ),
        )
        .expect("write project config");
        let paths = ConfigPaths::from_roots(&config_home, &data_home, &workspace)
            .with_model_catalog(&models_path);
        Self {
            _root: root,
            workspace,
            config_home,
            data_home,
            state_home,
            home,
            models_path,
            paths,
        }
    }

    fn store(&self) -> EnvSecretStore {
        EnvSecretStore::from_paths(&self.paths)
    }

    async fn build(&self) -> Runtime {
        Runtime::build(
            RuntimeOptions::new(self.workspace.clone())
                .with_paths(self.paths.clone())
                .with_state_root(self.state_home.clone()),
        )
        .await
        .expect("build TUI runtime")
    }

    fn command(&self, args: &[&str]) -> TokioCommand {
        let mut command = TokioCommand::new(env!("CARGO_BIN_EXE_opencode-rs"));
        command
            .args(args)
            .current_dir(&self.workspace)
            .env("XDG_CONFIG_HOME", &self.config_home)
            .env("XDG_DATA_HOME", &self.data_home)
            .env("XDG_STATE_HOME", &self.state_home)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("APPDATA", &self.config_home)
            .env("LOCALAPPDATA", &self.data_home)
            .env("OPENCODE_RS_MODELS", &self.models_path)
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        command
    }

    async fn run_cli(&self, args: &[&str], stdin_data: Option<&str>) -> Output {
        self.run_with_stdout(args, stdin_data, Stdio::piped()).await
    }

    async fn run_with_stdout(
        &self,
        args: &[&str],
        stdin_data: Option<&str>,
        stdout: Stdio,
    ) -> Output {
        let mut command = self.command(args);
        command.stdout(stdout).stderr(Stdio::piped());
        if stdin_data.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = command.spawn().expect("spawn opencode-rs");
        if let Some(data) = stdin_data {
            let mut stdin = child.stdin.take().expect("child stdin");
            stdin.write_all(data.as_bytes()).await.expect("write stdin");
            drop(stdin);
        }
        let output =
            tokio::time::timeout(std::time::Duration::from_secs(30), child.wait_with_output())
                .await
                .expect("CLI did not time out")
                .expect("wait for opencode-rs");
        output
    }
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[tokio::test]
async fn cli_secrets_pipe_receipts_filter_path_controls_but_json_preserves_paths() {
    let data = if cfg!(unix) {
        "data\u{202e}home\n\x1b[31m"
    } else {
        "data\u{202e}home"
    };
    let env = TuiEnv::without_auth("project\u{2066}name", data);
    let name = "LOCAL_DISPLAY_TEST";
    let checked = |output: Output| {
        assert!(output.status.success() && output.stderr.is_empty());
        let text = stdout_text(&output);
        assert!(!text.contains(SECRET_A));
        assert!(text.contains(name));
        text
    };
    let saved = checked(env.run_cli(&["secrets", "set", name], Some(SECRET_A)).await);
    let table = checked(env.run_cli(&["secrets", "list"], None).await);
    let json = checked(env.run_cli(&["secrets", "list", "--json"], None).await);
    let removed = checked(env.run_cli(&["secrets", "remove", name], None).await);
    for (text, lines) in [(&saved, 2), (&table, 4), (&removed, 1)] {
        assert_eq!(text.lines().count(), lines);
        assert!(text.contains("data home") && text.contains("secrets.json"));
        assert!(!text.contains(['\u{202e}', '\u{2066}']));
        assert!(!text.chars().any(|c| c.is_control() && c != '\n'));
    }
    assert!(saved.contains("project name") && table.contains("project name"));
    assert!(table.contains(&format!("PROJECT {name:<36} updated ")));
    let value: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        value["store_path"],
        opencode_core::normalize_path(env.store().path())
    );
    assert_eq!(
        value["workspace_path"],
        opencode_core::normalize_path(&env.workspace)
    );
    assert_eq!(value["project"][0]["name"], name);
    assert!(!env.paths.auth_file.exists());
}

fn tool_context(workspace: &Path, session: Uuid) -> ToolContext {
    ToolContext {
        session_id: session,
        message_id: Uuid::new_v4(),
        call_id: "t107-tui-test".to_owned(),
        workspace_root: workspace.to_path_buf(),
        working_dir: workspace.to_path_buf(),
        agent_mode: AgentMode::Build,
        cancel: Default::default(),
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: Arc::new(AllowAllPermissionRequester),
        events: EventBus::default(),
    }
}

async fn execute_live_tool(
    runtime: &Runtime,
    name: &str,
    args: Value,
    ctx: &ToolContext,
) -> Result<opencode_core::tool::ToolOutput, opencode_core::tool::ToolError> {
    let tool = runtime
        .live_tools()
        .into_iter()
        .find(|tool| tool.name() == name)
        .unwrap_or_else(|| panic!("tool `{name}` is not registered"));
    tool.execute(args, ctx).await
}

// ---------------------------------------------------------------------------
// TUI/CLI runtime: store -> injection -> redaction
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tui_runtime_injects_global_and_project_secrets_and_redacts_results_without_rebuild() {
    let env = TuiEnv::new();
    let runtime = env.build().await;
    let workspace = runtime.workspace_root.clone();
    assert_eq!(workspace, env.workspace);
    let ctx = tool_context(&workspace, Uuid::new_v4());

    // Seed the shared store after the runtime was built: the provider re-reads
    // the store at every spawn/call, so no rebuild is required.
    let store = env.store();
    store
        .set(
            &workspace,
            "T107_PROJECT_TOKEN",
            SECRET_A,
            EnvSecretScope::Project,
        )
        .expect("project secret");
    store
        .set(
            &workspace,
            "T107_GLOBAL_TOKEN",
            SECRET_GLOBAL,
            EnvSecretScope::Global,
        )
        .expect("global secret");
    store
        .set(
            &workspace,
            "T107_SHARED_TOKEN",
            "global-shared-value-1111",
            EnvSecretScope::Global,
        )
        .expect("global shared");
    store
        .set(
            &workspace,
            "T107_SHARED_TOKEN",
            "project-shared-value-2222",
            EnvSecretScope::Project,
        )
        .expect("project override");

    // Foreground bash: both scopes are injected; the project secret overrides
    // the global one; `printenv` output is redacted.
    #[cfg(windows)]
    let foreground = &windows_shell::powershell(
        r#"'p-len=' + $env:T107_PROJECT_TOKEN.Length
$env:T107_PROJECT_TOKEN
'g-len=' + $env:T107_GLOBAL_TOKEN.Length
$env:T107_GLOBAL_TOKEN
'shared=' + $env:T107_SHARED_TOKEN"#,
    );
    #[cfg(not(windows))]
    let foreground = "printf 'p-len=%s\\n' \"${#T107_PROJECT_TOKEN}\"; printenv T107_PROJECT_TOKEN; printf 'g-len=%s\\n' \"${#T107_GLOBAL_TOKEN}\"; printenv T107_GLOBAL_TOKEN; printf 'shared=%s\\n' \"$T107_SHARED_TOKEN\"";
    let result = execute_live_tool(
        &runtime,
        "bash",
        json!({
            "command": foreground
        }),
        &ctx,
    )
    .await
    .expect("bash via live_tools");
    assert!(
        result.content.contains("p-len=28"),
        "content:\n{}",
        result.content
    );
    assert!(
        result.content.contains("g-len=27"),
        "content:\n{}",
        result.content
    );
    // Project override value wins (the global value is overridden) and both
    // configured values are redacted.
    assert!(
        result.content.contains("shared=***"),
        "content:\n{}",
        result.content
    );
    assert!(
        !result.content.contains(SECRET_A),
        "content:\n{}",
        result.content
    );
    assert!(
        !result.content.contains(SECRET_GLOBAL),
        "content:\n{}",
        result.content
    );
    assert!(!result.content.contains("project-shared-value-2222"));
    assert!(!result.content.contains("global-shared-value-1111"));

    // A read of a file containing a secret is redacted by the runtime's
    // RedactingTool wrapper.
    std::fs::write(
        workspace.join("notes-with-secret.txt"),
        format!("token={SECRET_A}\nplain line\n"),
    )
    .expect("write file");
    let read = execute_live_tool(
        &runtime,
        "read",
        json!({ "path": "notes-with-secret.txt" }),
        &ctx,
    )
    .await
    .expect("read via live_tools");
    assert!(
        read.content.contains("token=***"),
        "content:\n{}",
        read.content
    );
    assert!(
        !read.content.contains(SECRET_A),
        "read leaked:\n{}",
        read.content
    );
    assert!(read.content.contains("plain line"));

    // Background bash uses the same provider snapshot.
    #[cfg(windows)]
    let background = &windows_shell::powershell(
        r#"'bg-len=' + $env:T107_PROJECT_TOKEN.Length
$env:T107_PROJECT_TOKEN
'bg-global=' + $env:T107_GLOBAL_TOKEN"#,
    );
    #[cfg(not(windows))]
    let background = "printf 'bg-len=%s\\n' \"${#T107_PROJECT_TOKEN}\"; printenv T107_PROJECT_TOKEN; printf 'bg-global=%s\\n' \"$T107_GLOBAL_TOKEN\"";
    let spawn = execute_live_tool(
        &runtime,
        "bash",
        json!({
            "command": background,
            "background": true
        }),
        &ctx,
    )
    .await
    .expect("background spawn via live_tools");
    let shell_id = spawn
        .content
        .lines()
        .find_map(|line| line.strip_prefix("Shell ID: "))
        .unwrap_or_else(|| panic!("no shell id in:\n{}", spawn.content))
        .trim()
        .to_owned();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let final_tail = loop {
        let out = execute_live_tool(
            &runtime,
            "bash_output",
            json!({ "shell_id": shell_id, "wait_ms": 250 }),
            &ctx,
        )
        .await
        .expect("bash_output via live_tools");
        if out.content.contains("Status: exited") {
            break out.content;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "background did not finish:\n{}",
            out.content
        );
    };
    assert!(final_tail.contains("bg-len=28"), "tail:\n{final_tail}");
    assert!(final_tail.contains("bg-global=***"), "tail:\n{final_tail}");
    assert!(!final_tail.contains(SECRET_A), "tail leaked:\n{final_tail}");
    assert!(
        !final_tail.contains(SECRET_GLOBAL),
        "tail leaked:\n{final_tail}"
    );
    let notice = opencode_core::background_shells::BackgroundShells::global()
        .take_pending_notices(ctx.session_id)
        .into_iter()
        .next()
        .expect("completion notice");
    assert!(
        notice.output_tail.contains("***"),
        "notice:\n{}",
        notice.output_tail
    );
    assert!(
        !notice.output_tail.contains(SECRET_A),
        "notice leaked:\n{}",
        notice.output_tail
    );

    // Rotate in the store: the next spawn sees the new value (no rebuild).
    store
        .set(
            &workspace,
            "T107_PROJECT_TOKEN",
            "t107-tui-rotated-secret-DDDD",
            EnvSecretScope::Project,
        )
        .expect("rotate");
    #[cfg(windows)]
    let rotation = &windows_shell::powershell(
        r#"'rot-len=' + $env:T107_PROJECT_TOKEN.Length
$env:T107_PROJECT_TOKEN"#,
    );
    #[cfg(not(windows))]
    let rotation = "printf 'rot-len=%s\\n' \"${#T107_PROJECT_TOKEN}\"; printenv T107_PROJECT_TOKEN";
    let rotated = execute_live_tool(&runtime, "bash", json!({ "command": rotation }), &ctx)
        .await
        .expect("bash after rotation");
    assert!(
        rotated.content.contains("rot-len=28"),
        "content:\n{}",
        rotated.content
    );
    assert!(
        rotated.content.contains("***"),
        "content:\n{}",
        rotated.content
    );
    assert!(!rotated.content.contains("t107-tui-rotated-secret-DDDD"));
    assert!(!rotated.content.contains(SECRET_A));

    // A second workspace runtime does not see the first workspace's project
    // secret, but does see the global one.
    let other_workspace = env.workspace.parent().expect("parent").join("workspace-b");
    std::fs::create_dir_all(&other_workspace).expect("workspace b");
    let other_workspace = canonicalize_workspace(&other_workspace).expect("canonical b");
    std::fs::write(
        other_workspace.join("opencode.toml"),
        format!("default_model = \"{TEST_MODEL}\"\n"),
    )
    .expect("write other workspace config");
    let other_paths = ConfigPaths::from_roots(&env.config_home, &env.data_home, &other_workspace)
        .with_model_catalog(&env.models_path);
    store
        .set(
            &other_workspace,
            "T107_OTHER_TOKEN",
            SECRET_B,
            EnvSecretScope::Project,
        )
        .expect("other project secret");
    let other_runtime = Runtime::build(
        RuntimeOptions::new(other_workspace.clone())
            .with_paths(other_paths)
            .with_state_root(env.state_home.clone()),
    )
    .await
    .expect("build other runtime");
    let other_ctx = tool_context(&other_workspace, Uuid::new_v4());
    #[cfg(windows)]
    let isolated = &windows_shell::powershell(
        r#"if ($env:T107_PROJECT_TOKEN) { 'a=' + $env:T107_PROJECT_TOKEN } else { 'a=unset' }
if ($env:T107_OTHER_TOKEN) { 'b=' + $env:T107_OTHER_TOKEN } else { 'b=unset' }
if ($env:T107_GLOBAL_TOKEN) { 'g=' + $env:T107_GLOBAL_TOKEN } else { 'g=unset' }"#,
    );
    #[cfg(not(windows))]
    let isolated = "printf 'a=%s\\n' \"${T107_PROJECT_TOKEN-unset}\"; printf 'b=%s\\n' \"${T107_OTHER_TOKEN-unset}\"; printf 'g=%s\\n' \"${T107_GLOBAL_TOKEN-unset}\"";
    let other = execute_live_tool(
        &other_runtime,
        "bash",
        json!({
            "command": isolated
        }),
        &other_ctx,
    )
    .await
    .expect("bash in other workspace");
    assert!(
        other.content.contains("a=unset"),
        "content:\n{}",
        other.content
    );
    assert!(
        other.content.contains("b=***"),
        "content:\n{}",
        other.content
    );
    assert!(
        other.content.contains("g=***"),
        "content:\n{}",
        other.content
    );
    assert!(!other.content.contains(SECRET_B));
    assert!(!other.content.contains(SECRET_GLOBAL));

    runtime.shutdown().await;
    other_runtime.shutdown().await;
}

// ---------------------------------------------------------------------------
// CLI: `opencode-rs secrets ...`
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cli_secrets_closed_receipts_confirm_only_completed_changes_without_names_or_values() {
    let env = TuiEnv::new();
    let store = env.store();
    let name = "SYNTHETIC_PRIVATE_NAME";
    let closed = || {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        Stdio::from(writer)
    };
    store
        .set(&env.workspace, name, SECRET_GLOBAL, EnvSecretScope::Global)
        .unwrap();
    let set = ["secrets", "set", name];
    let remove = ["secrets", "remove", name];
    for (args, value, action, current) in [
        (&set, Some(SECRET_A), "saved", SECRET_A),
        (&set, Some(SECRET_B), "saved", SECRET_B),
        (&remove, None, "removed", SECRET_GLOBAL),
    ] {
        let output = env.run_with_stdout(args, value, closed()).await;
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert_eq!(stderr_text(&output).trim_end(), format!(
            "error: The secret was {action} but printing failed. Check secrets list before retrying."
        ));
        assert!(store.resolve(&env.workspace).unwrap()[name] == current);
    }
    let previous = std::fs::read(store.path()).unwrap();
    let noop = env.run_with_stdout(&remove, None, closed()).await;
    assert!(noop.status.success() && noop.stdout.is_empty() && noop.stderr.is_empty());
    for rejected in [name, "private-invalid", "LD_SYNTHETIC_PRIVATE"] {
        let invalid = env
            .run_with_stdout(&["secrets", "set", rejected], Some(""), closed())
            .await;
        assert_eq!(invalid.status.code(), Some(1));
        let err = stderr_text(&invalid);
        assert!(
            !err.contains("printing failed")
                && !err.contains(rejected)
                && !err.contains(SECRET_GLOBAL)
        );
    }
    assert!(std::fs::read(store.path()).unwrap() == previous);
    let corrupt = String::from_utf8(previous)
        .unwrap()
        .replace(name, "private-invalid");
    std::fs::write(store.path(), &corrupt).unwrap();
    for args in [&remove[..], &["secrets", "list", "--json"]] {
        let result = env.run_cli(args, None).await;
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        let err = stderr_text(&result);
        assert!(err.contains("unreadable or corrupt"));
        assert!(
            !err.contains("private-invalid") && !err.contains(SECRET_GLOBAL) && !err.contains(name)
        );
        assert!(std::fs::read_to_string(store.path()).unwrap() == corrupt);
    }
}

#[tokio::test]
async fn cli_secrets_preserve_exact_byte_limits_and_reject_invalid_replacements() {
    use opencode_integrations::env_secrets::MAX_ENV_SECRET_VALUE_BYTES as MAX;
    let env = TuiEnv::new();
    let args = ["secrets", "set", "T107_BOUNDED"];
    for ending in ["", "\n", "\r\n"] {
        let mut exact = format!(" \t{SECRET_A}β\r\n");
        exact.push_str(&"x".repeat(MAX - exact.len() - 2));
        exact.push_str(" \t");
        let out = env.run_cli(&args, Some(&format!("{exact}{ending}"))).await;
        assert!(out.status.success());
        assert!(!stdout_text(&out).contains(SECRET_A) && !stderr_text(&out).contains(SECRET_A));
        assert!(env.store().resolve(&env.workspace).unwrap()["T107_BOUNDED"] == exact);
    }
    let path = env.paths.secrets_file();
    let previous = std::fs::read(&path).unwrap();
    let over = format!("{SECRET_A}{}", "x".repeat(MAX + 1 - SECRET_A.len()));
    for ending in ["", "\n", "\r\n"] {
        let out = env.run_cli(&args, Some(&format!("{over}{ending}"))).await;
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty() && stderr_text(&out).contains("16 KiB"));
        assert!(!stderr_text(&out).contains(SECRET_A));
        assert!(std::fs::read(&path).unwrap() == previous);
    }
    let invalid = env.workspace.join("invalid-utf8");
    std::fs::write(&invalid, [SECRET_A.as_bytes(), b"\xff\r\n"].concat()).unwrap();
    let out = env
        .command(&args)
        .stdin(std::fs::File::open(invalid).unwrap())
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty() && stderr_text(&out).contains("UTF-8"));
    assert!(!stderr_text(&out).contains(SECRET_A));
    assert!(std::fs::read(path).unwrap() == previous);
}

#[tokio::test]
async fn cli_secrets_cancelled_partial_pipe_never_creates_a_value() {
    let env = TuiEnv::new();
    let mut child = env
        .command(&["secrets", "set", "T107_PARTIAL"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut writer = child.stdin.take().unwrap();
    writer
        .write_all(format!("{SECRET_A}\n").as_bytes())
        .await
        .unwrap();
    // A line ending alone is not EOF. A cancelled producer or consumer must
    // not have published the first line while more input could still arrive.
    assert!(
        tokio::time::timeout(Duration::from_millis(150), child.wait())
            .await
            .is_err()
    );
    child.start_kill().unwrap();
    let out = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    drop(writer);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty() && !stderr_text(&out).contains(SECRET_A));
    assert!(!env.paths.secrets_file().exists());
}

#[tokio::test]
async fn cli_secrets_stop_at_the_overflow_marker_without_waiting_for_eof() {
    use opencode_integrations::env_secrets::MAX_ENV_SECRET_VALUE_BYTES as MAX;
    let env = TuiEnv::new();
    let mut child = env
        .command(&["secrets", "set", "T107_BOUNDED", "--global"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut writer = child.stdin.take().unwrap();
    let partial = format!("{SECRET_A}{}\r\n", "x".repeat(MAX - SECRET_A.len()));
    let deadline = Duration::from_secs(10);
    tokio::time::timeout(deadline, writer.write_all(partial.as_bytes()))
        .await
        .unwrap()
        .unwrap();
    assert!(!env.paths.secrets_file().exists());
    writer.write_all(b"!").await.unwrap();
    let out = tokio::time::timeout(deadline, child.wait_with_output())
        .await
        .expect("a bounded read must reject overflow before EOF")
        .unwrap();
    drop(writer);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty() && stderr_text(&out).contains("16 KiB"));
    assert!(!stderr_text(&out).contains(SECRET_A));
    assert!(!env.paths.secrets_file().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_secrets_commands_manage_the_store_and_never_print_values() {
    let env = TuiEnv::new();
    let secret = "t107-cli-secret-VALUE-123";
    let global = "t107-cli-global-VALUE-456";

    // Empty list: valid JSON, metadata only, store not created yet.
    let out = env.run_cli(&["secrets", "list", "--json"], None).await;
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let listed: Value = serde_json::from_str(stdout_text(&out).trim()).expect("json list");
    assert_eq!(
        listed["workspace_path"],
        opencode_core::normalize_path(&env.workspace)
    );
    assert_eq!(listed["global"], json!([]));
    assert_eq!(listed["project"], json!([]));
    assert_eq!(
        listed["store_path"],
        opencode_core::normalize_path(&env.paths.data_dir.join("secrets.json"))
    );
    assert!(
        !env.paths.secrets_file().exists(),
        "list must not create the store"
    );

    // `secrets set NAME` reads the value from stdin (one trailing newline
    // stripped), stores it and never prints it.
    let out = env
        .run_cli(
            &["secrets", "set", "T107_CLI_TOKEN"],
            Some(&format!("{secret}\n")),
        )
        .await;
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let printed = format!("{}{}", stdout_text(&out), stderr_text(&out));
    assert!(
        !printed.contains(secret),
        "set printed the value:\n{printed}"
    );
    assert!(printed.contains("T107_CLI_TOKEN"), "set output:\n{printed}");
    assert!(printed.contains("project"), "set output:\n{printed}");

    // 0600 file + directory 0700; exact value (newline stripped).
    let store_path = env.paths.secrets_file();
    assert!(store_path.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = std::fs::metadata(&store_path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);
        let dir_mode = std::fs::metadata(store_path.parent().expect("data dir"))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
    }
    let resolved = env.store().resolve(&env.workspace).expect("resolve");
    assert_eq!(
        resolved.get("T107_CLI_TOKEN").map(String::as_str),
        Some(secret)
    );

    // Global scope.
    let out = env
        .run_cli(
            &["secrets", "set", "T107_CLI_GLOBAL", "--global"],
            Some(&format!("{global}\n")),
        )
        .await;
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    let printed = format!("{}{}", stdout_text(&out), stderr_text(&out));
    assert!(!printed.contains(global));
    assert!(printed.contains("global"));

    // `--json` list: both scopes, metadata only, never values / value keys.
    let out = env.run_cli(&["secrets", "list", "--json"], None).await;
    assert!(out.status.success());
    let stdout = stdout_text(&out);
    assert!(!stdout.contains(secret), "list leaked:\n{stdout}");
    assert!(!stdout.contains(global), "list leaked:\n{stdout}");
    assert!(
        !stdout.contains("\"value\""),
        "list has a value key:\n{stdout}"
    );
    let listed: Value = serde_json::from_str(stdout.trim()).expect("json list");
    assert_eq!(listed["global"][0]["name"], "T107_CLI_GLOBAL");
    assert_eq!(listed["global"][0]["scope"], "global");
    assert!(listed["global"][0]["updated_at"].as_i64().unwrap_or(0) > 0);
    assert_eq!(listed["project"][0]["name"], "T107_CLI_TOKEN");
    assert_eq!(listed["project"][0]["scope"], "project");
    let row = listed["project"][0].as_object().expect("row");
    let mut keys: Vec<&str> = row.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["name", "scope", "updated_at"]);

    // Human list shows both rows without values.
    let out = env.run_cli(&["secrets", "list"], None).await;
    assert!(out.status.success());
    let human = stdout_text(&out);
    assert!(
        human.contains("GLOBAL") && human.contains("T107_CLI_GLOBAL"),
        "human:\n{human}"
    );
    assert!(
        human.contains("PROJECT") && human.contains("T107_CLI_TOKEN"),
        "human:\n{human}"
    );
    assert!(
        !human.contains(secret) && !human.contains(global),
        "human leaked:\n{human}"
    );

    // Validation failures: clean exit 1, clean stderr, never the value.
    for (args, stdin, expected) in [
        (
            vec!["secrets", "set", "bad-name"],
            "some-secret-value\n",
            "invalid secret name",
        ),
        (
            vec!["secrets", "set", "PATH"],
            "some-secret-value\n",
            "reserved",
        ),
        (
            vec!["secrets", "set", "T107_EMPTY"],
            "\n",
            "must not be empty",
        ),
        (
            vec!["secrets", "set", "T107_SPACE"],
            "   \n",
            "only whitespace",
        ),
    ] {
        let out = env.run_cli(&args, Some(stdin)).await;
        assert!(!out.status.success(), "{args:?} must fail");
        let stderr = stderr_text(&out);
        assert!(stderr.contains(expected), "{args:?} stderr:\n{stderr}");
        assert!(
            !stderr.contains("some-secret-value"),
            "{args:?} leaked:\n{stderr}"
        );
        assert!(!stdout_text(&out).contains("some-secret-value"));
    }
    // Oversized value (16 KiB + 1).
    let huge = format!("v{}\n", "x".repeat(16 * 1024));
    let out = env
        .run_cli(&["secrets", "set", "T107_HUGE"], Some(&huge))
        .await;
    assert!(!out.status.success());
    assert!(
        stderr_text(&out).contains("too large"),
        "stderr:\n{}",
        stderr_text(&out)
    );
    assert!(!env
        .store()
        .resolve(&env.workspace)
        .expect("resolve")
        .contains_key("T107_HUGE"));

    // Remove: idempotent, scope-aware, refreshes metadata.
    let out = env
        .run_cli(&["secrets", "remove", "T107_CLI_TOKEN"], None)
        .await;
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    assert!(stdout_text(&out).contains("Removed project secret `T107_CLI_TOKEN`"));
    let out = env
        .run_cli(&["secrets", "remove", "T107_CLI_TOKEN"], None)
        .await;
    assert!(out.status.success());
    assert!(stdout_text(&out).contains("nothing to remove"));
    let out = env.run_cli(&["secrets", "list", "--json"], None).await;
    let listed: Value = serde_json::from_str(stdout_text(&out).trim()).expect("json list");
    assert_eq!(listed["project"], json!([]));
    assert_eq!(listed["global"][0]["name"], "T107_CLI_GLOBAL");
    let out = env
        .run_cli(&["secrets", "remove", "T107_CLI_GLOBAL", "--global"], None)
        .await;
    assert!(out.status.success());
    assert!(stdout_text(&out).contains("Removed global secret `T107_CLI_GLOBAL`"));
    let out = env.run_cli(&["secrets", "list", "--json"], None).await;
    let listed: Value = serde_json::from_str(stdout_text(&out).trim()).expect("json list");
    assert_eq!(listed["project"], json!([]));
    assert_eq!(listed["global"], json!([]));

    // Corrupt store: clean exit 1, clean error, file untouched.
    let corrupt =
        r#"{"version":1,"global":{"X":{"value":"corrupt-secret-value-999","updated_at":1}}"#;
    std::fs::write(&store_path, corrupt).expect("write corrupt");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&store_path, std::fs::Permissions::from_mode(0o600))
            .expect("0600");
    }
    let out = env.run_cli(&["secrets", "list", "--json"], None).await;
    assert!(!out.status.success());
    let stderr = stderr_text(&out);
    assert!(
        stderr.contains("unreadable or corrupt"),
        "stderr:\n{stderr}"
    );
    assert!(!stderr.contains("corrupt-secret-value-999"));
    assert_eq!(
        std::fs::read_to_string(&store_path).expect("still there"),
        corrupt
    );
    let out = env
        .run_cli(
            &["secrets", "set", "T107_FIXED"],
            Some("fixed-secret-value-1\n"),
        )
        .await;
    assert!(!out.status.success());
    assert!(stderr_text(&out).contains("unreadable or corrupt"));
    assert_eq!(
        std::fs::read_to_string(&store_path).expect("still there"),
        corrupt
    );
}

// ---------------------------------------------------------------------------
// CLI headless run: real turn with a scripted provider
// ---------------------------------------------------------------------------

/// Two-turn Anthropic cassette: step 1 calls `bash` to print the injected
/// secret's length and value; step 2 answers `TOKEN-REDACTED-OK`.
fn write_secret_bash_cassette(path: &Path, command: &str) {
    let event = |name: &str, data: Value| format!("event: {name}\ndata: {data}\n\n");
    let tool_call_frames = vec![
        event(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": "msg_t107_step1",
                    "type": "message",
                    "role": "assistant",
                    "model": TEST_MODEL,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {"input_tokens": 20, "output_tokens": 1}
                }
            }),
        ),
        event(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_t107_bash",
                    "name": "bash",
                    "input": {}
                }
            }),
        ),
        event(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {
                    "type": "input_json_delta",
                    "partial_json": serde_json::to_string(&json!({ "command": command }))
                        .expect("command json")
                }
            }),
        ),
        event(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        event(
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": "tool_use", "stop_sequence": null},
                "usage": {"output_tokens": 9}
            }),
        ),
        event("message_stop", json!({"type": "message_stop"})),
    ];
    let final_frames = vec![
        event(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": "msg_t107_step2",
                    "type": "message",
                    "role": "assistant",
                    "model": TEST_MODEL,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {"input_tokens": 30, "output_tokens": 1}
                }
            }),
        ),
        event(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "text", "text": ""}
            }),
        ),
        event(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": "TOKEN-REDACTED-OK"}
            }),
        ),
        event(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        event(
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                "usage": {"output_tokens": 3}
            }),
        ),
        event("message_stop", json!({"type": "message_stop"})),
    ];
    let turn_one = json!({"status": 200, "headers": {}, "sse_frames": tool_call_frames});
    let turn_two = json!({"status": 200, "headers": {}, "sse_frames": final_frames});
    std::fs::write(path, format!("{turn_one}\n{turn_two}\n")).expect("write cassette");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_run_turn_injects_the_stored_secret_and_sends_only_redacted_output_to_the_model() {
    let env = TuiEnv::new();
    let secret = "t107-cli-live-secret-9876543210";
    let cassette = env
        .workspace
        .parent()
        .expect("root")
        .join("secret-bash.jsonl");
    #[cfg(windows)]
    let probe = &windows_shell::powershell(
        r#"'len=' + $env:T107_CLI_TOKEN.Length
$env:T107_CLI_TOKEN"#,
    );
    #[cfg(not(windows))]
    let probe = "printf 'len=%s\\n' \"${#T107_CLI_TOKEN}\"; printenv T107_CLI_TOKEN";
    write_secret_bash_cassette(&cassette, probe);
    let server = CassetteServer::start(&cassette).await;

    // Custom catalog pointing at the loopback cassette server + global
    // permissions (bash allowed under --yes anyway).
    std::fs::write(
        &env.models_path,
        format!(
            "[[providers]]\n\
             id = \"anthropic\"\n\
             kind = \"anthropic\"\n\
             base_url = \"{}\"\n\
             api_key_env = \"{TEST_API_KEY_ENV}\"\n\n\
             [[models]]\n\
             id = \"{TEST_MODEL}\"\n\
             provider = \"anthropic\"\n\
             context_window = 200000\n\
             max_output = 16384\n\
             supports_thinking = false\n\
             supports_caching = false\n\
             input_cost_per_mtok = 1.0\n\
             output_cost_per_mtok = 2.0\n",
            server.base_url().trim_end_matches('/')
        ),
    )
    .expect("write models");

    // Store the secret through the real CLI first.
    let out = env
        .run_cli(
            &["secrets", "set", "T107_CLI_TOKEN"],
            Some(&format!("{secret}\n")),
        )
        .await;
    assert!(out.status.success(), "stderr: {}", stderr_text(&out));
    assert!(!stdout_text(&out).contains(secret));

    // Run a real headless turn; the model's bash call must see the secret and
    // its tool result (sent back to the provider and printed as NDJSON) must
    // be redacted.
    let mut command = env.command(&["run", "--yes", "--json", "Print the token length"]);
    command.env(TEST_API_KEY_ENV, "t107-cli-test-key");
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null());
    let output = tokio::time::timeout(std::time::Duration::from_secs(40), command.output())
        .await
        .expect("run did not time out")
        .expect("run child");
    let stdout = stdout_text(&output);
    let stderr = stderr_text(&output);
    assert!(
        output.status.success(),
        "run failed (status {:?})\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status.code()
    );
    assert!(
        !stdout.contains(secret),
        "CLI stdout leaked the secret:\n{stdout}"
    );
    assert!(
        !stderr.contains(secret),
        "CLI stderr leaked the secret:\n{stderr}"
    );
    assert!(
        stdout.contains(&format!("len={}", secret.len())),
        "redacted tool output should still show the length:\n{stdout}"
    );
    assert!(
        stdout.contains("***"),
        "redacted placeholder missing:\n{stdout}"
    );
    assert!(
        stdout.contains("TOKEN-REDACTED-OK"),
        "final text missing:\n{stdout}"
    );

    // The request bodies captured by the provider: the tool result sent to the
    // model is redacted, never the raw secret.
    let requests = server.recorded_bodies();
    assert!(
        requests.len() >= 2,
        "expected two provider calls, got {}",
        requests.len()
    );
    let body = &requests[1];
    assert!(
        !body.contains(secret),
        "provider request leaked the secret:\n{body}"
    );
    assert!(
        body.contains("***"),
        "provider request missing redaction marker:\n{body}"
    );
    assert!(
        body.contains(&format!("len={}", secret.len())),
        "provider request missing the visible length:\n{body}"
    );
    // The first request (before the tool ran) cannot contain the secret either.
    assert!(!requests[0].contains(secret));

    server.shutdown().await;
}

// ---------------------------------------------------------------------------
// Minimal local cassette replay server (two HTTP turns over loopback)
// ---------------------------------------------------------------------------

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

#[derive(Debug, Clone, Deserialize)]
struct CassetteTurn {
    status: u16,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    sse_frames: Vec<String>,
}

/// Replays a JSONL SSE cassette over an ephemeral loopback port and records
/// every request body (so tests can assert what the model actually receives).
struct CassetteServer {
    base_url: String,
    requests: Arc<Mutex<Vec<String>>>,
    accept_task: JoinHandle<()>,
}

impl CassetteServer {
    async fn start(cassette_path: &Path) -> Self {
        let text = std::fs::read_to_string(cassette_path).expect("read cassette");
        let turns: Vec<CassetteTurn> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("parse cassette line"))
            .collect();
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind cassette listener");
        let address = listener.local_addr().expect("cassette address");
        let remaining = Arc::new(Mutex::new(VecDeque::from(turns)));
        let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let (ready_sender, ready_receiver) = oneshot::channel();
        let accept_task = tokio::spawn(run_cassette_server(
            listener,
            Arc::clone(&remaining),
            Arc::clone(&requests),
            ready_sender,
        ));
        ready_receiver.await.expect("cassette server ready");
        Self {
            base_url: format!("http://{address}"),
            requests,
            accept_task,
        }
    }

    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn recorded_bodies(&self) -> Vec<String> {
        self.requests.lock().expect("requests lock").clone()
    }

    async fn shutdown(self) {
        self.accept_task.abort();
        let _ = self.accept_task.await;
    }
}

async fn run_cassette_server(
    listener: TcpListener,
    turns: Arc<Mutex<VecDeque<CassetteTurn>>>,
    requests: Arc<Mutex<Vec<String>>>,
    ready: oneshot::Sender<()>,
) {
    let _ = ready.send(());
    loop {
        let Ok((stream, _peer)) = listener.accept().await else {
            break;
        };
        let turns = Arc::clone(&turns);
        let requests = Arc::clone(&requests);
        tokio::spawn(async move {
            let _ = serve_cassette_connection(stream, turns, requests).await;
        });
    }
}

async fn serve_cassette_connection(
    mut stream: TcpStream,
    turns: Arc<Mutex<VecDeque<CassetteTurn>>>,
    requests: Arc<Mutex<Vec<String>>>,
) -> std::io::Result<()> {
    let Some(body) = read_cassette_request(&mut stream).await? else {
        return Ok(());
    };
    requests.lock().expect("requests lock").push(body);
    let turn = turns.lock().expect("turns lock").pop_front();
    let turn = turn.unwrap_or(CassetteTurn {
        status: 400,
        headers: HashMap::new(),
        sse_frames: vec![
            r#"{"type":"error","error":{"type":"test_error","message":"cassette exhausted"}}"#
                .to_owned(),
        ],
    });
    write_cassette_turn(&mut stream, &turn).await?;
    stream.shutdown().await?;
    Ok(())
}

async fn read_cassette_request(stream: &mut TcpStream) -> std::io::Result<Option<String>> {
    const MAX_HEADER_BYTES: usize = 256 * 1024;
    let mut buffer: Vec<u8> = Vec::new();
    let mut scratch = [0u8; 2048];
    let header_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Ok(None);
        }
        let read = stream.read(&mut scratch).await?;
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&scratch[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let content_length: usize = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse().ok())
        .unwrap_or(0);
    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut scratch).await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&scratch[..read]);
    }
    body.truncate(content_length);
    Ok(Some(String::from_utf8_lossy(&body).into_owned()))
}

async fn write_cassette_turn(stream: &mut TcpStream, turn: &CassetteTurn) -> std::io::Result<()> {
    let reason = match turn.status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Status",
    };
    let mut head = format!("HTTP/1.1 {} {reason}\r\n", turn.status);
    let mut has_content_type = false;
    for (name, value) in &turn.headers {
        if name.eq_ignore_ascii_case("content-length") || name.eq_ignore_ascii_case("connection") {
            continue;
        }
        if name.eq_ignore_ascii_case("content-type") {
            has_content_type = true;
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if !has_content_type {
        let content_type = if turn.status == 200 {
            "text/event-stream"
        } else {
            "application/json"
        };
        head.push_str(&format!("content-type: {content_type}\r\n"));
    }
    head.push_str("connection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).await?;
    let payload = turn.sse_frames.concat();
    if turn.status == 200 {
        for chunk in payload.as_bytes().chunks(53) {
            stream.write_all(chunk).await?;
            stream.flush().await?;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    } else {
        stream.write_all(payload.as_bytes()).await?;
        stream.flush().await?;
    }
    Ok(())
}

#[tokio::test]
async fn fetched_text_is_paged_only_after_redaction_and_only_by_its_own_session() {
    use opencode_core::{normalize_path, Message, Role, ToolError};
    use opencode_storage::repository::NewSession;
    use opencode_tools::truncate::MAX_TOOL_OUTPUT_BYTES;
    let env = TuiEnv::new();
    let runtime = env.build().await;
    env.store()
        .set(
            &env.workspace,
            "T107_PROJECT_TOKEN",
            SECRET_A,
            EnvSecretScope::Project,
        )
        .unwrap();
    let db = &runtime.repository;
    let root = normalize_path(&env.workspace);
    let create = || {
        db.create_session(&NewSession::new(&root, TEST_MODEL))
            .unwrap()
            .id
    };
    let session = create();
    let owner = Message::text(session, Role::Assistant, "fetch", 2);
    db.append_message(&owner).unwrap();
    let mut ctx = tool_context(&env.workspace, session);
    ctx.message_id = owner.id;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/guide", listener.local_addr().unwrap());
    // Cross the old byte cutoff with a credential, then put a second
    // credential and a multibyte paragraph beyond the original preview.
    let text = format!(
        "{}{}\nsecond line t107-tui-test-key\n{}last line",
        "x".repeat(MAX_TOOL_OUTPUT_BYTES - 44),
        SECRET_A,
        "🎯".repeat(20000)
    );
    let server = tokio::spawn(async move {
        let (mut conn, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buf = [0; 1024];
        while !request.windows(4).any(|s| s == b"\r\n\r\n") {
            let count = conn.read(&mut buf).await.unwrap();
            assert!(count > 0);
            request.extend_from_slice(&buf[..count]);
        }
        assert!(request.starts_with(b"GET /guide "));
        let response=format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",text.len(),text);
        conn.write_all(response.as_bytes()).await.unwrap();
    });
    let output = execute_live_tool(&runtime, "webfetch", json!({"url":url}), &ctx)
        .await
        .unwrap();
    server.await.unwrap();
    assert!(output.truncated);
    assert_eq!(output.metadata["truncated"], true);
    assert!(output.content.len() <= MAX_TOOL_OUTPUT_BYTES);
    assert!(!output.content.contains("t107-"));
    assert!(!output.metadata.to_string().contains("t107-"));
    let handle = output.content.split_once("output://").unwrap().1;
    let id = Uuid::parse_str(&handle[..36]).unwrap();
    let cached = db.cached_output(&root, session, id).unwrap().unwrap();
    assert!(cached.contains("***\nsecond line ***\n🎯"));
    assert_eq!(cached.matches('🎯').count(), 20000);
    assert!(cached.ends_with("last line"));
    assert!(!cached.contains("t107-"));
    assert!(db
        .cached_output("wrong workspace", session, id)
        .unwrap()
        .is_none());
    // The only listener is gone. Reading this UUID cannot perform another fetch.
    let args = json!({"path":format!("output://{id}"),"offset":2,"limit":1});
    let page = execute_live_tool(&runtime, "read", args.clone(), &ctx)
        .await
        .unwrap();
    assert!(page.content.starts_with("second line ***\n"));
    let end = execute_live_tool(
        &runtime,
        "read",
        json!({"path":format!("output://{id}"),"offset":3,"column":20000}),
        &ctx,
    )
    .await
    .unwrap();
    assert_eq!(end.content, "🎯last line\n");
    let other = tool_context(&env.workspace, create());
    assert!(matches!(
        execute_live_tool(&runtime, "read", args, &other).await,
        Err(ToolError::NotFound(_))
    ));
}

#[tokio::test]
async fn inactive_and_rotated_credentials_are_hidden_before_scoring_history_or_paging_results() {
    use opencode_core::{normalize_path, Message, Role};
    use opencode_storage::repository::NewSession;

    let env = TuiEnv::new();
    let runtime = env.build().await;
    let db = &runtime.repository;
    let root = normalize_path(&env.workspace);
    let caller = db
        .create_session(&NewSession::new(&root, TEST_MODEL))
        .unwrap()
        .id;
    let target = db
        .create_session(&NewSession::new(&root, TEST_MODEL).with_title("Release t107-tui-test-key"))
        .unwrap()
        .id;
    let text = "Notes t107-tui-test-key rotated-secret-marker";
    db.append_message(&Message::text(target, Role::Assistant, text, 1))
        .unwrap();
    let owner = Message::text(caller, Role::Assistant, "result", 2);
    db.append_message(&owner).unwrap();
    let id = db
        .cache_output(&root, caller, owner.id, text)
        .unwrap()
        .unwrap();
    std::fs::write(env.workspace.join("note.txt"), text).unwrap();
    // Both messages and the cache predate the second profile.
    env.paths
        .auth_store()
        .save_profile("anthropic", "second", "rotated-secret-marker")
        .unwrap();
    let ctx = tool_context(&env.workspace, caller);
    for args in [
        json!({"path":"note.txt"}),
        json!({"path":format!("history://{target}")}),
        json!({"path":"history://search","query":"Notes"}),
        json!({"path":format!("output://{id}")}),
    ] {
        let report = execute_live_tool(&runtime, "read", args, &ctx)
            .await
            .unwrap();
        assert!(
            report.content.contains("Notes *** ***"),
            "missing scrubbed text"
        );
        assert!(!report.content.contains("t107-tui-test-key"));
        assert!(!report.content.contains("rotated-secret-marker"));
    }
    for query in ["t107-tui-test-key", "rotated-secret-marker"] {
        let report = execute_live_tool(
            &runtime,
            "read",
            json!({"path":"history://search","query":query}),
            &ctx,
        )
        .await
        .unwrap();
        assert!(report.content.starts_with("0 matches"));
        assert!(!report.content.contains(&target.to_string()));
    }
    let output = execute_live_tool(
        &runtime,
        "read",
        json!({"path":format!("output://{id}"),"column":9}),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!output.content.contains("107-tui"));
    assert!(output.content.contains("***"));
}

#[tokio::test]
async fn invalid_credentials_withhold_even_short_results_without_data_in_errors() {
    let env = TuiEnv::new();
    let runtime = env.build().await;
    let ctx = tool_context(&env.workspace, Uuid::new_v4());
    std::fs::write(env.workspace.join("private.txt"), "sample-secret-12345").unwrap();
    std::fs::write(
        &env.paths.auth_file,
        "[providers.anthropic]\napi_key=\"sample-secret-12345",
    )
    .unwrap();
    let result = execute_live_tool(&runtime, "read", json!({"path":"private.txt"}), &ctx).await;
    let message = result.unwrap_err().to_string();
    assert!(message.contains("safely redacted"));
    assert!(!message.contains("sample-secret"));
    assert!(!message.contains("private.txt"));
}

#[path = "env_secrets/edit_preflight.rs"]
mod edit_preflight;
