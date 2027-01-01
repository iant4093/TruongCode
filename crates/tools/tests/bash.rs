//! Integration tests for the PTY-backed `bash` tool (T1.B3).
//!
//! Every test runs local shell builtins only (no network, no external tools
//! beyond the platform shell) and uses short timeouts. Unix-specific process
//! assertions live in the `unix_shell` module.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use opencode_core::event::EventBus;
use opencode_core::file_tracker::{FileRecord, FileTracker};
use opencode_core::mode::AgentMode;
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
use opencode_core::tool::{Tool, ToolContext, ToolError};
use opencode_tools::bash::BashTool;
use serde_json::json;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Permission requester stub that records every request and returns a fixed
/// decision.
struct StubPermissionRequester {
    decision: PermissionDecision,
    requests: Mutex<Vec<PermissionRequest>>,
}

impl StubPermissionRequester {
    fn new(decision: PermissionDecision) -> Self {
        Self {
            decision,
            requests: Mutex::new(Vec::new()),
        }
    }

    fn recorded(&self) -> Vec<PermissionRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

#[async_trait]
impl PermissionRequester for StubPermissionRequester {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(request);
        Ok(self.decision)
    }
}

/// File tracker stub: the bash tool never touches file tracking.
struct NoopFileTracker;

impl FileTracker for NoopFileTracker {
    fn record(&self, _path: &Path, _hash: &str) {}

    fn get(&self, _path: &Path) -> Option<FileRecord> {
        None
    }

    fn invalidate(&self, _path: &Path) {}

    fn clear(&self) {}
}

/// Snapshot manager stub: the bash tool never snapshots.
struct NoopSnapshotManager;

#[async_trait]
impl SnapshotManager for NoopSnapshotManager {
    async fn snapshot(
        &self,
        session_id: Uuid,
        message_id: Uuid,
        paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        Ok(SnapshotRecord {
            id: Uuid::new_v4(),
            session_id,
            message_id,
            git_tree_oid: String::new(),
            files: paths
                .iter()
                .map(|path| opencode_core::normalize_path(path))
                .collect(),
            created_at: opencode_core::now_millis(),
        })
    }

    async fn restore(&self, _snapshot_id: Uuid) -> Result<(), SnapshotError> {
        Ok(())
    }

    async fn latest(&self, _session_id: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        Ok(None)
    }
}

/// Build a `ToolContext` rooted at `temp` with the supplied collaborators.
fn context(
    temp: &TempDir,
    requester: Arc<StubPermissionRequester>,
    mode: AgentMode,
    cancel: CancellationToken,
) -> ToolContext {
    let workspace = temp.path().to_path_buf();
    ToolContext {
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        call_id: "bash-test-call".to_owned(),
        workspace_root: workspace.clone(),
        working_dir: workspace,
        agent_mode: mode,
        cancel,
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: requester,
        events: EventBus::default(),
    }
}

/// Build a `Build`-mode context whose permission requester allows everything.
fn allow_context(temp: &TempDir) -> (ToolContext, Arc<StubPermissionRequester>) {
    let requester = Arc::new(StubPermissionRequester::new(PermissionDecision::Allow));
    let ctx = context(
        temp,
        requester.clone(),
        AgentMode::Build,
        CancellationToken::new(),
    );
    (ctx, requester)
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn windows_echo_smoke() {
    let temp = TempDir::new().expect("tempdir");
    let (ctx, _requester) = allow_context(&temp);
    let tool = BashTool::new();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        tool.execute(json!({ "command": "echo windows-ok" }), &ctx),
    )
    .await;
    match result {
        Err(_) => panic!("windows echo command timed out after 15s"),
        Ok(Err(error)) => panic!("windows echo command failed: {error}"),
        Ok(Ok(output)) => {
            assert!(
                output.content.contains("windows-ok"),
                "unexpected output: {}",
                output.content
            );
            assert!(
                output.content.contains("Exit code: 0"),
                "unexpected output: {}",
                output.content
            );
        }
    }
}

#[tokio::test]
async fn history_selector_never_reaches_pty_or_pipe_even_with_explicit_overrides() {
    use opencode_tools::env_secrets::StaticEnvSecrets;
    const CHILD: &str = "TRUONGCODE_TEST_HISTORY_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "history_selector_never_reaches_pty_or_pipe_even_with_explicit_overrides",
            ])
            .env(CHILD, "1")
            .env_remove("TRUONGCODE_SHELL")
            .env("OPENCODE_RS_DB", "history/parent.db")
            .env("OpenCode_RS_dB", "history/alias.db")
            .env("OPENCODE_RS_DB_OTHER", "keep")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allow_context(&temp);
    let configured = BashTool::new().with_env_secrets(Arc::new(StaticEnvSecrets::from_pairs([
        ("OPENCODE_RS_DB", "history/local.db"),
        ("opencode_rs_db", "history/override.db"),
        ("TC_HISTORY_ALLOWED", "visible"),
    ])));
    #[cfg(unix)]
    let command = r#"test -z "${OPENCODE_RS_DB+x}" && test -z "${OpenCode_RS_dB+x}" && test -z "${opencode_rs_db+x}" && test "$OPENCODE_RS_DB_OTHER" = keep && test "$TC_HISTORY_ALLOWED" = visible"#;
    #[cfg(windows)]
    let command = "if defined OPENCODE_RS_DB exit /b 1 & if not x%OPENCODE_RS_DB_OTHER%==xkeep exit /b 2 & if not x%TC_HISTORY_ALLOWED%==xvisible exit /b 3 & exit /b 0";
    for args in [
        json!({"command":command,"timeout_ms":5000}),
        json!({"command":command,"yield_ms":5000}),
    ] {
        let result = configured.execute(args, &ctx).await.unwrap();
        assert_eq!(result.metadata["exit_code"], 0, "{}", result.content);
        assert!(std::env::var_os("OPENCODE_RS_DB").is_some());
        assert!(std::env::var_os("OpenCode_RS_dB").is_some());
    }
}

#[tokio::test]
async fn pty_drops_inherited_vte_and_api_keys_before_applying_user_settings() {
    use opencode_tools::env_secrets::StaticEnvSecrets;

    // Isolate the parent environment without mutating variables observed by
    // concurrent tests. Use the default interpreter for this platform.
    let (marker, api_key, setting) = if cfg!(windows) {
        ("vTe_VeRsIoN", "TC_TEST_Api_Key", "vte_version_extra")
    } else {
        ("VTE_VERSION", "TC_TEST_API_KEY", "VTE_VERSION_EXTRA")
    };
    const CHILD: &str = "TRUONGCODE_TEST_EMBEDDED_PTY_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "pty_drops_inherited_vte_and_api_keys_before_applying_user_settings",
            ])
            .env(CHILD, "1")
            .env_remove("TRUONGCODE_SHELL")
            .env(marker, "7600")
            .env(api_key, "dummy-key")
            .env("VTE_VERSION_EXTRA", "保持")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let temp = TempDir::new().unwrap();
    let (ctx, _) = allow_context(&temp);
    let configured = BashTool::new().with_env_secrets(Arc::new(StaticEnvSecrets::from_pairs([
        ("VTE_VERSION", "explicit"),
        (setting, "変更"),
    ])));
    #[cfg(unix)]
    let commands = [
        r#"test -z "${VTE_VERSION+x}" && test -z "${TC_TEST_API_KEY+x}" && test "$VTE_VERSION_EXTRA" = 保持"#,
        r#"test "$VTE_VERSION" = explicit && test -z "${TC_TEST_API_KEY+x}" && test "$VTE_VERSION_EXTRA" = 変更"#,
    ];
    // Keep cmd commands quote-free so they exercise ConPTY, not raw pipes.
    #[cfg(windows)]
    let commands = [
        "if defined VTE_VERSION exit /b 1 & if defined TC_TEST_API_KEY exit /b 2 & if not x%VTE_VERSION_EXTRA%==x保持 exit /b 3 & exit /b 0",
        "if not x%VTE_VERSION%==xexplicit exit /b 4 & if defined TC_TEST_API_KEY exit /b 5 & if not x%VTE_VERSION_EXTRA%==x変更 exit /b 6 & exit /b 0",
    ];
    for (tool, command) in [BashTool::new(), configured].into_iter().zip(commands) {
        let result = tool
            .execute(json!({"command": command, "timeout_ms": 5000}), &ctx)
            .await
            .unwrap();
        assert_eq!(result.metadata["exit_code"], 0, "{}", result.content);
    }
}

#[test]
#[cfg(windows)]
fn windows_provider_scrubbing_covers_mixed_case_and_registry_only_entries() {
    let mut command = portable_pty::CommandBuilder::new("cmd.exe");
    command.env("TRUONGCODE_TEST_Api_Key", "dummy-provider-credential");
    command.env("TRUONGCODE_TEST_KEEP", "other");
    opencode_tools::bash::scrub_provider_env(&mut command);
    assert!(command.get_env("TRUONGCODE_TEST_API_KEY").is_none());
    assert_eq!(
        command.get_env("TRUONGCODE_TEST_KEEP"),
        Some(std::ffi::OsStr::new("other"))
    );
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn windows_conpty_checks_workdir_and_reports_exit_code() {
    let temp = TempDir::new().unwrap();
    let nested = temp.path().join("directory with spaces");
    std::fs::create_dir(&nested).unwrap();
    let (ctx, requester) = allow_context(&temp);
    let result = BashTool::new().execute(
        json!({"command":"echo marker>proof.txt & exit /b 7", "workdir":"directory with spaces", "timeout_ms":5000}),
        &ctx,
    ).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(nested.join("proof.txt"))
            .unwrap()
            .trim(),
        "marker"
    );
    assert!(
        result.content.contains("Exit code: 7"),
        "{}",
        result.content
    );
    let requests = requester.recorded();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].target.contains("/directory with spaces]"));
    assert!(BashTool::new()
        .execute(json!({"command":"echo denied", "workdir":".."}), &ctx)
        .await
        .is_err());
    assert_eq!(requester.recorded().len(), 1);
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn windows_cmd_preserves_nested_quotes_and_paths_with_spaces() {
    let temp = TempDir::new().unwrap();
    let (ctx, requester) = allow_context(&temp);
    let command = r#"cmd.exe /D /S /C "echo "quoted value">"proof with spaces.txt"" & echo "stdout" & echo "stderr" 1>&2 & exit /b 7"#;
    let output = BashTool::new()
        .execute(json!({"command":command, "timeout_ms":5000}), &ctx)
        .await
        .unwrap();
    assert_eq!(requester.recorded()[0].target, command);
    assert_eq!(
        std::fs::read_to_string(temp.path().join("proof with spaces.txt"))
            .unwrap()
            .trim(),
        r#""quoted value""#
    );
    assert!(output.content.contains(r#""stdout""#), "{}", output.content);
    assert!(output.content.contains(r#""stderr""#), "{}", output.content);
    assert!(
        output.content.contains("Exit code: 7"),
        "{}",
        output.content
    );
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn windows_conpty_timeout_stops_a_blocked_builtin() {
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allow_context(&temp);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        BashTool::new().execute(
            json!({"command":"set /p input=waiting", "timeout_ms":800}),
            &ctx,
        ),
    )
    .await
    .unwrap();
    assert!(matches!(result, Err(ToolError::Timeout(_))), "{result:?}");
}

#[test]
fn definition_and_contract_metadata() {
    let tool = BashTool::new();
    assert_eq!(tool.name(), "bash");
    let definition = tool.definition();
    assert_eq!(definition.name, "bash");
    assert!(!definition.description.is_empty());
    assert_eq!(tool.permission_action(), Some(PermissionAction::Shell));
    assert!(!tool.is_read_only());
    assert!(tool
        .affected_paths(&json!({ "command": "echo hi" }))
        .is_empty());

    let parameters = &definition.parameters;
    assert_eq!(parameters["required"], json!(["command"]));
    assert_eq!(parameters["properties"]["command"]["type"], json!("string"));
    assert_eq!(
        parameters["properties"]["timeout_ms"]["type"],
        json!("integer")
    );
    assert_eq!(parameters["properties"]["workdir"]["type"], json!("string"));
}

#[tokio::test]
async fn cwd_alias_uses_the_reviewed_directory_relative_to_the_session() {
    let temp = TempDir::new().unwrap();
    let (mut ctx, requester) = allow_context(&temp);
    ctx.working_dir = temp.path().join("session");
    let folder = ctx.working_dir.join("test folder");
    std::fs::create_dir_all(&folder).unwrap();
    let tool = BashTool::new();
    let cmd = "echo visited > cwd-marker.txt";
    let output = tool
        .execute(json!({"command":cmd,"cwd":"test folder"}), &ctx)
        .await
        .unwrap();
    assert_eq!(output.metadata["exit_code"], 0, "{}", output.content);
    assert!(folder.join("cwd-marker.txt").is_file());
    assert!(!ctx.working_dir.join("cwd-marker.txt").exists());
    assert!(!temp.path().join("cwd-marker.txt").exists());
    let recorded = requester.recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].action, PermissionAction::Shell);
    assert_eq!(
        recorded[0].target,
        format!(
            "{cmd}\n[workdir: {}]",
            opencode_core::normalize_path(&folder)
        )
    );
    assert!(tool.definition().parameters["properties"]
        .get("cwd")
        .is_none());
}

#[tokio::test]
async fn cwd_alias_never_falls_back_on_ambiguous_invalid_or_unavailable_directories() {
    let temp = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let (ctx, requester) = allow_context(&temp);
    let tool = BashTool::new();
    let command = "echo should-not-run";
    for args in [
        json!({"command":command,"cwd":null}),
        json!({"command":command,"cwd":false}),
        json!({"command":command,"cwd":42}),
        json!({"command":command,"cwd":{}}),
        json!({"command":command,"cwd":""}),
        json!({"command":command,"cwd":"  "}),
        json!({"command":command,"workdir":".","cwd":"."}),
        json!({"command":command,"workdir":null,"cwd":"."}),
        json!({"command":command,"workdir":".","cwd":"other","background":true}),
    ] {
        assert!(matches!(
            tool.execute(args, &ctx).await,
            Err(ToolError::InvalidArguments(_))
        ));
    }
    for dir in [outside.path(), Path::new("missing")] {
        assert!(tool
            .execute(json!({"command":command,"cwd":dir}), &ctx)
            .await
            .is_err());
    }
    assert!(requester.recorded().is_empty());
}

#[tokio::test]
async fn cwd_alias_and_workdir_have_identical_denial_mode_and_cancel_behavior() {
    let temp = TempDir::new().unwrap();
    let requester = Arc::new(StubPermissionRequester::new(PermissionDecision::Deny));
    let mut ctx = context(
        &temp,
        requester.clone(),
        AgentMode::Build,
        CancellationToken::new(),
    );
    let tool = BashTool::new();
    let command = "echo no > denied.txt";
    let a = json!({"command":command,"cwd":"."});
    let b = json!({"command":command,"workdir":"."});
    let err = tool.execute(a.clone(), &ctx).await.unwrap_err();
    assert!(matches!(err, ToolError::PermissionDenied { .. }));
    assert_eq!(err, tool.execute(b, &ctx).await.unwrap_err());
    assert_eq!(requester.recorded().len(), 2);
    for mode in [AgentMode::Plan, AgentMode::Explore] {
        ctx.agent_mode = mode;
        assert!(matches!(
            tool.execute(a.clone(), &ctx).await,
            Err(ToolError::Unsupported(_))
        ));
    }
    assert_eq!(requester.recorded().len(), 2);
    let (ctx, _) = allow_context(&temp);
    ctx.cancel.cancel();
    assert!(matches!(
        tool.execute(a, &ctx).await,
        Err(ToolError::Cancelled)
    ));
    assert!(!temp.path().join("denied.txt").exists());
}

#[tokio::test]
async fn foreign_shell_options_never_silently_change_where_or_how_a_command_runs() {
    let temp = TempDir::new().unwrap();
    let (ctx, requester) = allow_context(&temp);
    let tool = BashTool::new();
    for (wrong, expected) in [
        ("working_directory", "workdir"),
        ("workingDirectory", "workdir"),
        ("work_dir", "workdir"),
        ("workDir", "workdir"),
        ("directory", "workdir"),
        ("run_in_background", "background"),
        ("runInBackground", "background"),
        ("yield_time_ms", "yield_ms"),
        ("yieldTimeMs", "yield_ms"),
        ("yieldMs", "yield_ms"),
        ("timeoutMs", "timeout_ms"),
        ("timeout_seconds", "timeout_ms"),
        ("timeoutSeconds", "timeout_ms"),
    ] {
        let mut input = json!({"command":"echo test > unexpected.txt"});
        input[wrong] = json!("PRIVATE option");
        let error = tool.execute(input, &ctx).await.unwrap_err();
        assert!(matches!(error, ToolError::InvalidArguments(_)), "{wrong}");
        let detail = error.to_string();
        assert!(
            detail.contains(expected) && !detail.contains("PRIVATE"),
            "{wrong}: {detail}"
        );
    }
    assert!(requester.recorded().is_empty());
    assert!(!temp.path().join("unexpected.txt").exists());
}

#[tokio::test]
async fn malformed_shell_fields_identify_the_correction_without_quoting_input() {
    let temp = TempDir::new().unwrap();
    let (ctx, requester) = allow_context(&temp);
    let tool = BashTool::new();
    for (input, expected) in [
        (json!("PRIVATE"), "object"),
        (json!({"command": ["PRIVATE"]}), "command"),
        (json!({"command":"echo ok","workdir":false}), "workdir"),
        (json!({"command":"echo ok","background":"true"}), "boolean"),
        (
            json!({"command":"echo ok","background":"PRIVATE"}),
            "background",
        ),
        (
            json!({"command":"echo ok","timeout":"PRIVATE"}),
            "timeout_ms",
        ),
        (
            json!({"command":"echo ok","timeout_ms":"PRIVATE"}),
            "timeout_ms",
        ),
        (
            json!({"command":"echo ok","yield_ms":"PRIVATE"}),
            "yield_ms",
        ),
    ] {
        let error = tool.execute(input, &ctx).await.unwrap_err();
        assert!(matches!(error, ToolError::InvalidArguments(_)));
        let detail = error.to_string();
        assert!(
            detail.contains(expected) && !detail.contains("PRIVATE"),
            "{detail}"
        );
    }
    assert!(requester.recorded().is_empty());
}

#[tokio::test]
async fn supported_shell_aliases_and_standard_metadata_keep_the_existing_launch_contract() {
    let temp = TempDir::new().unwrap();
    let (ctx, requester) = allow_context(&temp);
    let tool = BashTool::new();
    let result = tool.execute(json!({
        "command":"echo ready",
        "description":"Short check", "cwd":".", "timeout":10000, "background":false, "yield_ms":null,
    }), &ctx).await.unwrap();
    assert!(result.content.contains("ready"));
    assert_eq!(requester.recorded().len(), 1);
}

#[tokio::test]
async fn invalid_arguments_return_invalid_arguments_without_side_effects(
) -> Result<(), Box<dyn std::error::Error>> {
    let temp = TempDir::new()?;
    let (ctx, requester) = allow_context(&temp);
    let tool = BashTool::new();

    let cases = [
        json!({}),
        json!({ "command": 42 }),
        json!({ "command": "echo hi", "timeout_ms": -5 }),
        json!({ "command": "echo hi", "timeout_ms": "soon" }),
        json!({ "command": "echo hi", "workdir": 7 }),
        json!({ "command": "echo hi", "shell": "bash" }),
        json!({ "command": "echo hi", "shell": "./workspace-shell", "background": true }),
    ];
    for case in cases {
        let error = tool
            .execute(case, &ctx)
            .await
            .expect_err("malformed arguments must be rejected");
        assert!(
            matches!(error, ToolError::InvalidArguments(_)),
            "unexpected error: {error:?}"
        );
        assert!(
            error.to_string().starts_with("Invalid arguments: "),
            "unexpected display: {error}"
        );
    }
    assert!(
        requester.recorded().is_empty(),
        "permission must not be requested for invalid arguments"
    );
    Ok(())
}

#[tokio::test]
async fn zero_timeout_is_rejected_before_spawn() -> Result<(), Box<dyn std::error::Error>> {
    let temp = TempDir::new()?;
    let (ctx, requester) = allow_context(&temp);
    let error = BashTool::new()
        .execute(
            json!({ "command": "touch zero-timeout-sentinel", "timeout_ms": 0 }),
            &ctx,
        )
        .await
        .expect_err("zero timeout must be rejected");
    assert!(
        matches!(error, ToolError::InvalidInput(_)),
        "unexpected error: {error:?}"
    );
    assert!(!temp.path().join("zero-timeout-sentinel").exists());
    for args in [
        json!({"command":"echo should-not-run", "timeout":0}),
        json!({"command":"echo should-not-run", "timeout":500, "timeout_ms":600}),
    ] {
        let result = BashTool::new().execute(args, &ctx).await;
        assert!(
            matches!(
                result,
                Err(ToolError::InvalidInput(_) | ToolError::InvalidArguments(_))
            ),
            "{result:?}"
        );
    }
    assert!(requester.recorded().is_empty());
    Ok(())
}

#[cfg(unix)]
mod unix_shell {
    use std::time::{Duration, Instant};

    use super::*;

    /// Read a PID previously written to `path` by a shell command.
    fn read_pid(path: &Path) -> Option<i32> {
        std::fs::read_to_string(path)
            .ok()?
            .trim()
            .parse::<i32>()
            .ok()
    }

    /// `kill -0` equivalent: does a process with this PID still exist?
    fn process_exists(pid: i32) -> bool {
        // SAFETY: signal 0 performs only an existence/permission check.
        let result = unsafe { libc::kill(pid, 0) };
        if result == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    /// Poll until `pid` no longer exists, or fail after a bounded wait.
    async fn wait_until_process_gone(pid: i32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if !process_exists(pid) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Poll until `path` contains a PID.
    async fn wait_for_pid_file(path: &Path) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(pid) = read_pid(path) {
                return pid;
            }
            if Instant::now() >= deadline {
                panic!("timed out waiting for pid file {}", path.display());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn echo_reports_output_and_exit_code_zero() -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let (ctx, requester) = allow_context(&temp);
        let command = "echo hello";
        let output = BashTool::new()
            .execute(json!({ "command": command }), &ctx)
            .await?;

        assert!(
            output.content.contains("hello"),
            "content: {:?}",
            output.content
        );
        assert!(
            output.content.contains("Exit code: 0"),
            "content: {:?}",
            output.content
        );
        assert_eq!(output.content.matches("Exit code:").count(), 1);
        assert_eq!(output.metadata["exit_code"], json!(0));
        assert!(!output.truncated);
        assert!(output.diff.is_none());

        let requests = requester.recorded();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].action, PermissionAction::Shell);
        assert_eq!(requests[0].target, command);
        Ok(())
    }

    #[tokio::test]
    async fn non_zero_exit_is_a_successful_call_with_exit_code(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let (ctx, _) = allow_context(&temp);
        let output = BashTool::new()
            .execute(json!({ "command": "exit 7" }), &ctx)
            .await?;

        assert!(
            output.content.contains("Exit code: 7"),
            "content: {:?}",
            output.content
        );
        assert_eq!(output.metadata["exit_code"], json!(7));
        assert!(!output.truncated);
        Ok(())
    }

    #[tokio::test]
    async fn ansi_escape_sequences_are_stripped() -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let (ctx, _) = allow_context(&temp);
        let output = BashTool::new()
            .execute(
                json!({ "command": "printf '\\033[31mred\\033[0m\\n'" }),
                &ctx,
            )
            .await?;

        assert!(
            output.content.contains("red"),
            "content: {:?}",
            output.content
        );
        assert!(
            !output.content.contains('\u{1b}'),
            "ESC leaked into content: {:?}",
            output.content
        );
        assert!(
            !output.content.contains("[31m"),
            "ANSI parameters leaked into content: {:?}",
            output.content
        );
        assert!(output.content.contains("Exit code: 0"));
        Ok(())
    }

    #[tokio::test]
    async fn crlf_and_carriage_returns_are_normalized_to_line_feeds(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let (ctx, _) = allow_context(&temp);
        // The PTY turns each LF into CRLF on output; the lone CR from the
        // second line must also become a line feed.
        let output = BashTool::new()
            .execute(
                json!({ "command": "printf 'alpha\\nbeta\\rgamma\\n'" }),
                &ctx,
            )
            .await?;

        assert!(
            !output.content.contains('\r'),
            "CR leaked into content: {:?}",
            output.content
        );
        assert!(
            output.content.contains("alpha\nbeta\ngamma\n"),
            "content: {:?}",
            output.content
        );
        assert!(output.content.contains("Exit code: 0"));
        Ok(())
    }

    #[tokio::test]
    async fn horizontal_tabs_are_preserved() -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let (ctx, _) = allow_context(&temp);
        let output = BashTool::new()
            .execute(json!({ "command": "printf 'left\\tright\\n'" }), &ctx)
            .await?;

        assert!(
            output.content.contains("left\tright"),
            "tab was lost: {:?}",
            output.content
        );
        assert!(output.content.contains("Exit code: 0"));
        Ok(())
    }

    #[tokio::test]
    async fn stderr_is_merged_with_stdout() -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let (ctx, _) = allow_context(&temp);
        let output = BashTool::new()
            .execute(
                json!({ "command": "echo out-line; echo err-line >&2" }),
                &ctx,
            )
            .await?;

        assert!(
            output.content.contains("out-line"),
            "content: {:?}",
            output.content
        );
        assert!(
            output.content.contains("err-line"),
            "content: {:?}",
            output.content
        );
        assert!(output.content.contains("Exit code: 0"));
        Ok(())
    }

    #[tokio::test]
    async fn empty_output_still_reports_exactly_one_exit_code_line(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let (ctx, _) = allow_context(&temp);
        let output = BashTool::new()
            .execute(json!({ "command": "true" }), &ctx)
            .await?;

        assert_eq!(output.content, "Exit code: 0\n");
        assert_eq!(output.content.matches("Exit code:").count(), 1);
        assert_eq!(output.metadata["exit_code"], json!(0));
        Ok(())
    }

    #[tokio::test]
    async fn workdir_is_honored_absolute_relative_and_default(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let nested = temp.path().join("nested").join("deeper");
        std::fs::create_dir_all(&nested)?;
        let expected = std::fs::canonicalize(&nested)?;
        let (ctx, _) = allow_context(&temp);
        let tool = BashTool::new();

        // Relative workdir resolves against ctx.working_dir.
        let output = tool
            .execute(
                json!({ "command": "pwd", "workdir": "nested/deeper" }),
                &ctx,
            )
            .await?;
        let printed = output
            .content
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        assert_eq!(
            std::fs::canonicalize(&printed)?,
            expected,
            "content: {:?}",
            output.content
        );

        // An absolute workdir is used as given.
        let absolute = nested.to_string_lossy().into_owned();
        let output = tool
            .execute(json!({ "command": "pwd", "workdir": absolute }), &ctx)
            .await?;
        let printed = output
            .content
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        assert_eq!(
            std::fs::canonicalize(&printed)?,
            expected,
            "content: {:?}",
            output.content
        );

        // Omitted workdir defaults to ctx.working_dir.
        let output = tool.execute(json!({ "command": "pwd" }), &ctx).await?;
        let printed = output
            .content
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_owned();
        assert_eq!(
            std::fs::canonicalize(&printed)?,
            std::fs::canonicalize(temp.path())?,
            "content: {:?}",
            output.content
        );
        Ok(())
    }

    #[tokio::test]
    async fn missing_workdir_is_rejected_without_spawning() -> Result<(), Box<dyn std::error::Error>>
    {
        let temp = TempDir::new()?;
        let (ctx, _) = allow_context(&temp);
        let error = BashTool::new()
            .execute(
                json!({
                    "command": "touch missing-workdir-sentinel",
                    "workdir": "does-not-exist"
                }),
                &ctx,
            )
            .await
            .expect_err("a missing workdir must be rejected");
        assert!(
            matches!(error, ToolError::InvalidInput(_)),
            "unexpected error: {error:?}"
        );
        assert!(!temp.path().join("missing-workdir-sentinel").exists());
        Ok(())
    }

    #[tokio::test]
    async fn large_output_is_drained_without_deadlock() -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let (ctx, _) = allow_context(&temp);
        let command = "i=0; while [ $i -lt 4000 ]; do echo '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'; i=$((i+1)); done";
        let output = BashTool::new()
            .execute(json!({ "command": command, "timeout_ms": 30000 }), &ctx)
            .await?;

        assert!(
            output.content.len() > 200_000,
            "expected a large drained output, got {} bytes",
            output.content.len()
        );
        assert!(output.content.contains("Exit code: 0"));
        Ok(())
    }

    #[tokio::test]
    async fn timeout_kills_process_tree_and_returns_partial_output_promptly(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let (ctx, _) = allow_context(&temp);
        let command =
            "echo $$ > shell.pid; echo before-timeout; sleep 30 & echo $! > child.pid; wait";
        let started = Instant::now();
        let result = BashTool::new()
            .execute(json!({ "command": command, "timeout_ms": 800 }), &ctx)
            .await;
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(5),
            "timeout returned only after {elapsed:?}"
        );

        let error = result.expect_err("a timed-out command must fail");
        let ToolError::Timeout(message) = error else {
            panic!("expected ToolError::Timeout, got {error:?}");
        };
        assert!(message.contains("timed out"), "message: {message:?}");
        assert!(
            message.contains("before-timeout"),
            "partial output missing from timeout error: {message:?}"
        );

        let shell_pid = read_pid(&temp.path().join("shell.pid")).expect("shell pid file");
        let child_pid = read_pid(&temp.path().join("child.pid")).expect("child pid file");
        assert!(
            wait_until_process_gone(shell_pid).await,
            "shell process {shell_pid} is still alive"
        );
        assert!(
            wait_until_process_gone(child_pid).await,
            "child process {child_pid} is still alive"
        );
        Ok(())
    }

    #[tokio::test]
    async fn cancellation_kills_process_tree() -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let cancel = CancellationToken::new();
        let requester = Arc::new(StubPermissionRequester::new(PermissionDecision::Allow));
        let ctx = context(&temp, requester, AgentMode::Build, cancel.clone());
        let command = "echo $$ > shell.pid; sleep 30 & echo $! > child.pid; wait";
        let task = tokio::spawn(async move {
            BashTool::new()
                .execute(json!({ "command": command, "timeout_ms": 60000 }), &ctx)
                .await
        });

        let shell_pid = wait_for_pid_file(&temp.path().join("shell.pid")).await;
        let child_pid = wait_for_pid_file(&temp.path().join("child.pid")).await;
        assert!(process_exists(shell_pid), "shell should be running");
        assert!(process_exists(child_pid), "child should be running");

        let started = Instant::now();
        cancel.cancel();
        let result = task.await?;
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(5),
            "cancellation returned only after {elapsed:?}"
        );
        match result {
            Err(ToolError::Cancelled) => {}
            other => panic!("expected ToolError::Cancelled, got {other:?}"),
        }
        assert!(
            wait_until_process_gone(shell_pid).await,
            "shell process {shell_pid} is still alive"
        );
        assert!(
            wait_until_process_gone(child_pid).await,
            "child process {child_pid} is still alive"
        );
        Ok(())
    }

    #[tokio::test]
    async fn already_cancelled_token_returns_cancelled_without_spawning(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let cancel = CancellationToken::new();
        cancel.cancel();
        let requester = Arc::new(StubPermissionRequester::new(PermissionDecision::Allow));
        let ctx = context(&temp, requester, AgentMode::Build, cancel);
        let result = BashTool::new()
            .execute(json!({ "command": "touch cancelled-sentinel" }), &ctx)
            .await;
        match result {
            Err(ToolError::Cancelled) => {}
            other => panic!("expected ToolError::Cancelled, got {other:?}"),
        }
        assert!(!temp.path().join("cancelled-sentinel").exists());
        Ok(())
    }

    #[tokio::test]
    async fn permission_denied_never_runs_the_command() -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let requester = Arc::new(StubPermissionRequester::new(PermissionDecision::Deny));
        let ctx = context(
            &temp,
            requester.clone(),
            AgentMode::Build,
            CancellationToken::new(),
        );
        let command = "touch denied-sentinel";
        let result = BashTool::new()
            .execute(json!({ "command": command }), &ctx)
            .await;
        match result {
            Err(ToolError::PermissionDenied { action, target }) => {
                assert_eq!(action, PermissionAction::Shell);
                assert_eq!(target, command);
            }
            other => panic!("expected ToolError::PermissionDenied, got {other:?}"),
        }
        assert!(
            !temp.path().join("denied-sentinel").exists(),
            "command ran despite permission denial"
        );
        let requests = requester.recorded();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].action, PermissionAction::Shell);
        assert_eq!(requests[0].target, command);
        Ok(())
    }

    #[tokio::test]
    async fn plan_and_explore_modes_are_rejected_before_spawn(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for mode in [AgentMode::Plan, AgentMode::Explore] {
            let temp = TempDir::new()?;
            let requester = Arc::new(StubPermissionRequester::new(PermissionDecision::Allow));
            let ctx = context(&temp, requester.clone(), mode, CancellationToken::new());
            let sentinel = format!("{}-sentinel", mode.as_str());
            let command = format!("touch {sentinel}");
            let result = BashTool::new()
                .execute(json!({ "command": command }), &ctx)
                .await;
            match result {
                Err(ToolError::Unsupported(message)) => {
                    assert!(message.contains("read-only"), "message: {message:?}");
                }
                other => panic!("expected ToolError::Unsupported for {mode}, got {other:?}"),
            }
            assert!(
                !temp.path().join(&sentinel).exists(),
                "command ran in {mode} mode"
            );
            assert!(
                requester.recorded().is_empty(),
                "permission must not be requested in {mode} mode"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn shell_rechecks_inherited_directory_after_permission() {
        struct SwapDirectory(PathBuf, PathBuf);
        #[async_trait]
        impl PermissionRequester for SwapDirectory {
            async fn request(
                &self,
                _request: PermissionRequest,
            ) -> Result<PermissionDecision, PermissionError> {
                std::fs::remove_dir(&self.0).unwrap();
                std::os::unix::fs::symlink(&self.1, &self.0).unwrap();
                Ok(PermissionDecision::Allow)
            }
        }
        let temp = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let nested = temp.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let (mut ctx, _) = allow_context(&temp);
        ctx.working_dir = nested.clone();
        ctx.permission_requester = Arc::new(SwapDirectory(nested, outside.path().to_owned()));
        let error = BashTool::new()
            .execute(json!({"command":"echo test > sentinel"}), &ctx)
            .await
            .unwrap_err();
        assert!(matches!(error, ToolError::InvalidInput(_)));
        assert!(!outside.path().join("sentinel").exists());
    }

    #[tokio::test]
    async fn inherited_session_directory_is_visible_in_shell_permission() {
        let temp = TempDir::new().unwrap();
        let nested = temp.path().join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let (mut ctx, requester) = allow_context(&temp);
        ctx.working_dir = nested.clone();
        let output = BashTool::new()
            .execute(json!({"command":"pwd"}), &ctx)
            .await
            .unwrap();
        assert!(output.content.contains("nested"));
        let requests = requester.recorded();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].target,
            format!("pwd\n[workdir: {}]", opencode_core::normalize_path(&nested))
        );
    }

    #[tokio::test]
    async fn explicit_workdir_is_in_the_permission_target_and_outside_workdir_is_rejected(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let nested = temp.path().join("nested");
        std::fs::create_dir_all(&nested)?;
        let (ctx, requester) = allow_context(&temp);

        let output = BashTool::new()
            .execute(json!({ "command": "pwd", "workdir": "nested" }), &ctx)
            .await?;
        assert!(
            output.content.contains("nested"),
            "content: {:?}",
            output.content
        );
        let requests = requester.recorded();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0].target.contains("[workdir: "),
            "explicit workdir must be visible in the permission target: {:?}",
            requests[0].target
        );
        assert!(
            requests[0].target.contains("nested"),
            "target: {:?}",
            requests[0].target
        );

        // A workdir outside the workspace is rejected before any permission
        // request or spawn.
        let outside = TempDir::new()?;
        let (ctx, requester) = allow_context(&temp);
        let outside_arg = outside.path().to_string_lossy().into_owned();
        let error = BashTool::new()
            .execute(json!({ "command": "pwd", "workdir": outside_arg }), &ctx)
            .await
            .expect_err("outside workdir must be rejected");
        assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");
        assert!(
            requester.recorded().is_empty(),
            "outside workdir must be rejected before permission: {:?}",
            requester.recorded()
        );

        let outside_name = outside
            .path()
            .file_name()
            .expect("outside dir name")
            .to_string_lossy()
            .into_owned();
        let traversal = format!("../{outside_name}");
        let error = BashTool::new()
            .execute(json!({ "command": "pwd", "workdir": traversal }), &ctx)
            .await
            .expect_err("traversal workdir must be rejected");
        assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");
        Ok(())
    }

    #[tokio::test]
    async fn provider_api_key_env_vars_are_scrubbed_from_the_shell_environment(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // A unique `_API_KEY` variable stands in for provider keys: the shell
        // child must not see it. No real credential is involved.
        std::env::set_var("TRUONGCODE_BASH_TEST_ONLY_API_KEY", "dummy-not-a-secret");
        let temp = TempDir::new()?;
        let (ctx, _requester) = allow_context(&temp);
        let result = BashTool::new()
            .execute(
                json!({
                    "command": "printf 'leaked=%s\\n' \"${TRUONGCODE_BASH_TEST_ONLY_API_KEY:-unset}\"",
                    "timeout_ms": 5000
                }),
                &ctx,
            )
            .await;
        std::env::remove_var("TRUONGCODE_BASH_TEST_ONLY_API_KEY");
        let output = result?;
        assert!(
            output.content.contains("leaked=unset"),
            "child shell must not inherit provider-key-like variables: {:?}",
            output.content
        );
        assert!(
            !output.content.contains("dummy-not-a-secret"),
            "dummy key leaked into child output: {:?}",
            output.content
        );
        Ok(())
    }

    #[tokio::test]
    async fn final_diagnostic_survives_both_capture_and_model_limits(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for compiler in [
            "yes 'Compiling generated project ...' | head -c 2300000; printf '\\n'",
            "yes 'Compiling generated project ...' | tr -d '\\n' | head -c 2300000",
        ] {
            let temp = TempDir::new()?;
            let (ctx, approvals) = allow_context(&temp);
            let command = format!(
                r#"printf 'Starting build\n'; {compiler}; printf 'ERROR FINAL: main.rs:17: missing semicolon\n' >&2; exit 2"#
            );
            let output = BashTool::new()
                .execute(json!({"command": command, "timeout_ms": 30000}), &ctx)
                .await?;
            assert_eq!(approvals.recorded().len(), 1);
            assert!(output.truncated);
            assert_eq!(output.metadata["exit_code"], json!(2));
            let preview = opencode_core::agent::truncate::truncate_tool_output_to(
                &output.content,
                "build",
                temp.path(),
            )?;
            let spill = std::fs::read_to_string(preview.full_output_path.unwrap())?;
            for (label, text) in [
                ("bash", &output.content),
                ("preview", &preview.content),
                ("spill", &spill),
            ] {
                assert!(text.contains("Starting build"), "{label} lost the start");
                assert!(
                    text.contains("ERROR FINAL: main.rs:17: missing semicolon"),
                    "{label} lost the diagnosis"
                );
                assert!(text.contains("Exit code: 2"), "{label} lost the exit");
                assert!(
                    text.contains("bash output truncated at 2 MiB"),
                    "{label} lost the capture warning"
                );
            }
            assert!(spill.len() > 1024 * 1024);
            assert!(spill.contains("middle omitted"));
            assert_eq!(spill, output.content);
        }
        Ok(())
    }

    #[tokio::test]
    async fn huge_output_is_capped_with_a_truncation_marker(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let temp = TempDir::new()?;
        let (ctx, _requester) = allow_context(&temp);
        let output = BashTool::new()
            .execute(
                json!({ "command": "yes A | head -c 3000000", "timeout_ms": 30000 }),
                &ctx,
            )
            .await?;
        assert!(
            output.truncated,
            "oversized output should be marked truncated"
        );
        assert!(
            output.content.contains("bash output truncated at 2 MiB"),
            "truncation marker missing: len={}",
            output.content.len()
        );
        assert!(
            output.content.len() < 2_300_000,
            "output must be bounded near 2 MiB, got {} bytes",
            output.content.len()
        );
        assert!(output.content.contains("Exit code: 0"));
        Ok(())
    }
}
