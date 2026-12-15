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

#[cfg(windows)]
#[test]
fn windows_conpty_stage_probe() {
    use std::sync::mpsc;
    use std::time::Duration;

    let (tx, rx) = mpsc::channel::<String>();
    let _probe = std::thread::spawn(move || {
        let _ = tx.send("thread-start".to_owned());
        let system = portable_pty::native_pty_system();
        let _ = tx.send("before-openpty".to_owned());
        let pair = match system.openpty(portable_pty::PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        }) {
            Ok(pair) => pair,
            Err(error) => {
                let _ = tx.send(format!("openpty-error: {error}"));
                return;
            }
        };
        let _ = tx.send("after-openpty".to_owned());
        let mut command = portable_pty::CommandBuilder::new("cmd.exe");
        command.arg("/C");
        command.arg("echo probe-ok");
        let _ = tx.send("before-spawn".to_owned());
        let mut child = match pair.slave.spawn_command(command) {
            Ok(child) => child,
            Err(error) => {
                let _ = tx.send(format!("spawn-error: {error}"));
                return;
            }
        };
        let _ = tx.send(format!("after-spawn pid={:?}", child.process_id()));
        std::thread::sleep(Duration::from_millis(700));
        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = tx.send(format!("try-wait-complete code={}", status.exit_code()));
                return;
            }
            Ok(None) => {
                let _ = tx.send("try-wait-none".to_owned());
            }
            Err(error) => {
                let _ = tx.send(format!("try-wait-error: {error}"));
            }
        }
        let _ = tx.send("before-wait".to_owned());
        match child.wait() {
            Ok(status) => {
                let _ = tx.send(format!("wait-returned code={}", status.exit_code()));
            }
            Err(error) => {
                let _ = tx.send(format!("wait-error: {error}"));
            }
        }
    });

    let mut stages = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    while std::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(remaining.min(Duration::from_secs(2))) {
            Ok(stage) => {
                let terminal = stage.starts_with("wait-") || stage.contains("-error");
                stages.push(stage);
                if terminal {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    panic!("windows conpty stage probe: {stages:?}");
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
}
