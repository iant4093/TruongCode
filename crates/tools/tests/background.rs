//! T81: real-process integration tests for background shells and the
//! `bash_output` / `bash_wait` / `bash_kill` tools.
//!
//! Every test uses local shell builtins (plus `awk` for bulk output) and
//! short-lived processes; no network and no API keys. Each test owns a fresh
//! session id, so the process-global registry never shares state between
//! tests, and shutdown/kill cleanup is asserted explicitly.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use opencode_core::background_shells::{BackgroundShells, ShellStatus};
use opencode_core::event::EventBus;
use opencode_core::file_tracker::{FileRecord, FileTracker};
use opencode_core::mode::AgentMode;
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
use opencode_core::tool::{Tool, ToolContext, ToolError};
use opencode_tools::background::{BashKillTool, BashOutputTool, BashWaitTool};
use opencode_tools::bash::BashTool;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// ToolContext collaborators
// ---------------------------------------------------------------------------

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

struct NoopFileTracker;

impl FileTracker for NoopFileTracker {
    fn record(&self, _path: &Path, _hash: &str) {}
    fn get(&self, _path: &Path) -> Option<FileRecord> {
        None
    }
    fn invalidate(&self, _path: &Path) {}
    fn clear(&self) {}
}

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

fn context_for(
    workspace: &Path,
    session_id: Uuid,
    requester: Arc<StubPermissionRequester>,
    mode: AgentMode,
    cancel: CancellationToken,
) -> ToolContext {
    ToolContext {
        session_id,
        message_id: Uuid::new_v4(),
        call_id: "background-test-call".to_owned(),
        workspace_root: workspace.to_path_buf(),
        working_dir: workspace.to_path_buf(),
        agent_mode: mode,
        cancel,
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: requester,
        events: EventBus::default(),
    }
}

/// A fresh `Build`-mode session with an allow-all requester.
struct ShellHarness {
    temp: TempDir,
    session: Uuid,
    requester: Arc<StubPermissionRequester>,
    cancel: CancellationToken,
}

impl ShellHarness {
    fn new() -> Self {
        Self {
            temp: TempDir::new().expect("tempdir"),
            session: Uuid::new_v4(),
            requester: Arc::new(StubPermissionRequester::new(PermissionDecision::Allow)),
            cancel: CancellationToken::new(),
        }
    }

    fn ctx(&self) -> ToolContext {
        context_for(
            self.temp.path(),
            self.session,
            Arc::clone(&self.requester),
            AgentMode::Build,
            self.cancel.clone(),
        )
    }

    /// Spawn a background command and return the parsed shell id and pid.
    async fn spawn(&self, command: &str) -> (String, Option<u32>) {
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            BashTool::new().execute(
                json!({ "command": command, "background": true }),
                &self.ctx(),
            ),
        )
        .await
        .expect("background bash spawn must return immediately")
        .expect("background bash must succeed");
        let shell_id = output.metadata["shell_id"]
            .as_str()
            .expect("shell id in metadata")
            .to_owned();
        let pid = output.metadata["pid"].as_u64().map(|pid| pid as u32);
        assert_eq!(output.metadata["status"], json!("running"));
        (shell_id, pid)
    }

    async fn output(&self, args: Value) -> Result<opencode_core::ToolOutput, ToolError> {
        BashOutputTool::new().execute(args, &self.ctx()).await
    }

    async fn wait(&self, args: Value) -> Result<opencode_core::ToolOutput, ToolError> {
        BashWaitTool::new().execute(args, &self.ctx()).await
    }

    async fn kill(&self, shell_id: &str) -> Result<opencode_core::ToolOutput, ToolError> {
        BashKillTool::new()
            .execute(json!({ "shell_id": shell_id }), &self.ctx())
            .await
    }

    async fn cleanup(&self) {
        BackgroundShells::global()
            .shutdown_session(self.session, Duration::from_secs(6))
            .await;
    }
}

fn content_of(output: &opencode_core::ToolOutput) -> &str {
    &output.content
}

/// The captured-output portion of a rendered shell result (after the
/// command preview, so tests can assert what the process actually printed).
fn output_body(content: &str) -> &str {
    for marker in ["Output tail (", "Output: ("] {
        if let Some(index) = content.find(marker) {
            let rest = &content[index..];
            return rest.split_once('\n').map_or("", |(_, body)| body);
        }
    }
    ""
}

fn is_hex_shell_id(id: &str) -> bool {
    id.strip_prefix("sh_")
        .is_some_and(|rest| rest.len() == 8 && rest.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: `kill(pid, 0)` performs only an existence/permission check and
    // delivers no signal.
    let result = unsafe { libc::kill(pid, 0) };
    if result == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn process_alive(_pid: u32) -> bool {
    true
}

/// Poll until `pid` is gone (reaped), failing the test after 4 seconds.
async fn assert_process_dead(pid: u32) {
    #[cfg(unix)]
    {
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if !process_alive(pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!process_alive(pid), "process {pid} is still alive");
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// Poll `bash_output` until `needle` appears (test-side polling only; the
/// product guidance is to use `bash_wait`).
async fn wait_for_output(harness: &ShellHarness, shell_id: &str, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let output = harness
            .output(json!({ "shell_id": shell_id, "max_bytes": 65536 }))
            .await
            .expect("bash_output while running");
        if output_body(content_of(&output)).contains(needle) {
            return output.content;
        }
        assert!(
            Instant::now() < deadline,
            "output never contained `{needle}`: {}",
            output.content
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn parse_child_pid(content: &str) -> Option<u32> {
    content.lines().find_map(|line| {
        line.strip_prefix("CHILD=")
            .and_then(|rest| rest.trim().parse::<u32>().ok())
    })
}

/// Poll `bash_output` until the shell's `CHILD=<pid>` output line arrives.
async fn wait_for_child_pid(harness: &ShellHarness, shell_id: &str) -> (u32, String) {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let output = harness
            .output(json!({ "shell_id": shell_id, "max_bytes": 65536 }))
            .await
            .expect("bash_output while waiting for child pid");
        if let Some(pid) = parse_child_pid(output_body(&output.content)) {
            return (pid, output.content);
        }
        assert!(
            Instant::now() < deadline,
            "CHILD=<pid> never appeared in output: {}",
            output.content
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ---------------------------------------------------------------------------
// Definition + foreground regression
// ---------------------------------------------------------------------------

#[test]
fn bash_definition_advertises_background_and_tools_keep_shell_permission() {
    let bash = BashTool::new();
    let definition = bash.definition();
    assert_eq!(definition.parameters["required"], json!(["command"]));
    assert_eq!(
        definition.parameters["properties"]["background"]["type"],
        json!("boolean")
    );
    assert!(definition.description.contains("background: true"));
    assert!(definition.description.contains("bash_output"));
    assert!(definition.description.contains("bash_wait"));
    assert!(definition.description.contains("bash_kill"));

    for (tool, name) in [
        (
            Arc::new(BashOutputTool::new()) as Arc<dyn Tool>,
            "bash_output",
        ),
        (Arc::new(BashWaitTool::new()) as Arc<dyn Tool>, "bash_wait"),
        (Arc::new(BashKillTool::new()) as Arc<dyn Tool>, "bash_kill"),
    ] {
        assert_eq!(tool.name(), name);
        assert_eq!(tool.definition().name, name);
        assert_eq!(tool.permission_action(), Some(PermissionAction::Shell));
        assert!(!tool.is_read_only(), "{name} must stay out of Plan/Explore");
        assert_eq!(
            tool.definition().parameters["required"],
            json!(["shell_id"])
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreground_bash_stays_blocking_and_has_no_shell_id(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let output = BashTool::new()
        .execute(
            json!({ "command": "printf 'foreground-ok\\n'", "timeout_ms": 5000 }),
            &harness.ctx(),
        )
        .await?;
    assert!(content_of(&output).contains("foreground-ok"));
    assert!(content_of(&output).contains("Exit code: 0"));
    assert!(output.metadata.get("shell_id").is_none());
    assert!(harness
        .output(json!({ "shell_id": "sh_00000000" }))
        .await
        .is_err());
    harness.cleanup().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Spawn / output / wait / notice claim
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_spawn_returns_immediately_with_shell_id_pid_and_running_status(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let started = Instant::now();
    let output = BashTool::new()
        .execute(
            json!({ "command": "sleep 1; echo BG_ONE_DONE", "background": true }),
            &harness.ctx(),
        )
        .await?;
    let spawn_elapsed = started.elapsed();
    assert!(
        spawn_elapsed < Duration::from_millis(800),
        "background bash must return immediately, took {spawn_elapsed:?}"
    );
    let content = content_of(&output);
    let shell_id = output.metadata["shell_id"]
        .as_str()
        .expect("shell_id metadata")
        .to_owned();
    assert!(
        is_hex_shell_id(&shell_id),
        "unexpected shell id: {shell_id}"
    );
    assert!(content.contains(&format!("Shell ID: {shell_id}")));
    assert!(content.contains("Status: running"), "content: {content}");
    assert!(content.contains("PID: "), "content: {content}");
    assert!(content.contains("sleep 1; echo BG_ONE_DONE"));
    assert!(content.contains("in-memory tail buffer"));
    assert!(content.contains("You will be notified automatically"));
    assert!(content.contains("bash_output"));
    assert!(content.contains("bash_wait"));
    assert!(content.contains("Do not poll"));
    assert_eq!(output.metadata["background"], json!(true));
    assert_eq!(output.metadata["status"], json!("running"));
    assert!(output.metadata["pid"].as_u64().is_some());
    assert_eq!(output.metadata["timeout_ms"], Value::Null);
    assert!(!output.truncated);
    // The spawn permission target is the command, like foreground bash.
    assert_eq!(
        harness.requester.recorded()[0].target,
        "sleep 1; echo BG_ONE_DONE"
    );

    // Running output read: status running, no exit code yet.
    let running = harness.output(json!({ "shell_id": shell_id })).await?;
    assert_eq!(running.metadata["status"], json!("running"));
    assert_eq!(running.metadata["running"], json!(true));
    assert!(content_of(&running).contains("Status: running"));
    assert!(content_of(&running).contains("still running"));
    assert!(running.metadata["exit_code"].is_null());

    // bash_wait blocks until exit and returns the final result inline.
    let waited = harness
        .wait(json!({ "shell_id": shell_id, "timeout_ms": 5000 }))
        .await?;
    assert_eq!(waited.metadata["status"], json!("exited"));
    assert_eq!(waited.metadata["running"], json!(false));
    assert_eq!(waited.metadata["exit_code"], json!(0));
    assert_eq!(waited.metadata["timed_out"], json!(false));
    assert!(content_of(&waited).contains("Exit code: 0"));
    assert!(content_of(&waited).contains("BG_ONE_DONE"));
    assert!(content_of(&waited).contains("Wait result: the shell finished."));
    assert!(started.elapsed() >= Duration::from_millis(900));

    // The inline wait result claimed the notice: nothing left for the runner.
    assert!(
        BackgroundShells::global()
            .take_pending_notices(harness.session)
            .is_empty(),
        "bash_wait must suppress the completion notice"
    );
    // bash_wait again is a cheap idempotent final read.
    let again = harness.wait(json!({ "shell_id": shell_id })).await?;
    assert_eq!(again.metadata["exit_code"], json!(0));
    assert!(content_of(&again).contains("BG_ONE_DONE"));
    harness.cleanup().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_output_reads_incrementally_and_returns_the_current_tail(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let (shell_id, _pid) = harness
        .spawn("sleep 0.25; printf 'first-chunk\\n'; sleep 1; printf 'second-chunk\\n'")
        .await;

    // `wait_ms` returns as soon as new output arrives (or exit); it must not
    // wait for the whole sleep when the first chunk is already/soon visible.
    let started = Instant::now();
    let output = harness
        .output(json!({ "shell_id": shell_id, "wait_ms": 3000 }))
        .await?;
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "wait_ms should return when new output arrives, took {:?}",
        started.elapsed()
    );
    assert!(output_body(content_of(&output)).contains("first-chunk"));
    assert!(!output_body(content_of(&output)).contains("second-chunk"));
    assert!(output.metadata["running"].as_bool().unwrap_or(false));
    assert_eq!(output.metadata["wait_ms"], json!(3000));

    let waited = harness
        .wait(json!({ "shell_id": shell_id, "timeout_ms": 5000 }))
        .await?;
    assert_eq!(waited.metadata["status"], json!("exited"));
    assert_eq!(waited.metadata["exit_code"], json!(0));
    assert!(output_body(content_of(&waited)).contains("first-chunk"));
    assert!(output_body(content_of(&waited)).contains("second-chunk"));

    // Repeated bash_output returns the current tail, not only new bytes.
    let after = harness
        .output(json!({ "shell_id": shell_id, "max_bytes": 65536 }))
        .await?;
    assert_eq!(after.metadata["status"], json!("exited"));
    assert!(output_body(content_of(&after)).contains("first-chunk"));
    assert!(output_body(content_of(&after)).contains("second-chunk"));
    assert!(content_of(&after).contains("bash_wait returns this final result inline"));
    harness.cleanup().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_output_wait_ms_waits_for_late_output() -> Result<(), Box<dyn std::error::Error>>
{
    let harness = ShellHarness::new();
    let (shell_id, _pid) = harness.spawn("sleep 0.4; printf 'late-output\\n'").await;
    let immediate = harness.output(json!({ "shell_id": shell_id })).await?;
    assert_eq!(immediate.metadata["status"], json!("running"));
    assert!(content_of(&immediate).contains("no output yet"));

    let started = Instant::now();
    let waited = harness
        .output(json!({ "shell_id": shell_id, "wait_ms": 3000 }))
        .await?;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(250) && elapsed < Duration::from_millis(2500),
        "wait_ms should wake when late output arrives, took {elapsed:?}"
    );
    assert!(output_body(content_of(&waited)).contains("late-output"));
    harness.cleanup().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Env scrubbing, cwd, workdir
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_env_scrubbing_cwd_and_workdir_match_foreground(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let nested = harness.temp.path().join("nested");
    std::fs::create_dir_all(&nested)?;
    let nested_canonical = nested.canonicalize()?;

    // Unique `_API_KEY` variable stands in for provider keys; the keep variable
    // proves unrelated environment is still inherited. No real credential.
    std::env::set_var("TRUONGCODE_BG_TEST_ONLY_API_KEY", "dummy-not-a-secret");
    std::env::set_var("TRUONGCODE_BG_TEST_KEEP", "kept-value");
    let output = BashTool::new()
        .execute(
            json!({
                "command": "printf 'key=%s keep=%s pwd=%s\\n' \"${TRUONGCODE_BG_TEST_ONLY_API_KEY:-unset}\" \"${TRUONGCODE_BG_TEST_KEEP:-unset}\" \"$(pwd)\"",
                "workdir": "nested",
                "background": true
            }),
            &harness.ctx(),
        )
        .await;
    std::env::remove_var("TRUONGCODE_BG_TEST_ONLY_API_KEY");
    std::env::remove_var("TRUONGCODE_BG_TEST_KEEP");
    let output = output?;
    let shell_id = output.metadata["shell_id"]
        .as_str()
        .expect("shell id")
        .to_owned();
    assert!(
        output.metadata["workdir"]
            .as_str()
            .is_some_and(|dir| dir.ends_with("/nested")),
        "workdir metadata: {}",
        output.metadata["workdir"]
    );
    // The permission target includes the explicit workdir, like foreground bash.
    let first_request = &harness.requester.recorded()[0];
    assert!(first_request.target.contains("[workdir: "));
    assert!(first_request.target.contains("nested"));

    let waited = harness
        .wait(json!({ "shell_id": shell_id, "timeout_ms": 5000 }))
        .await?;
    let content = content_of(&waited);
    assert!(content.contains("key=unset"), "content: {content}");
    assert!(content.contains("keep=kept-value"), "content: {content}");
    assert!(
        content.contains(&format!("pwd={}", nested_canonical.display())),
        "content: {content}"
    );
    assert!(!content.contains("dummy-not-a-secret"));
    harness.cleanup().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Bounded output tail + notices
// ---------------------------------------------------------------------------

const BIG_OUTPUT_COMMAND: &str =
    "awk 'BEGIN { for (i = 0; i < 5000; i++) printf \"line-%04d-abcdefghij\\n\", i }'";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_output_is_a_bounded_tail_with_truncation_flags(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let (shell_id, _pid) = harness.spawn(BIG_OUTPUT_COMMAND).await;
    let waited = harness
        .wait(json!({ "shell_id": shell_id, "timeout_ms": 10_000 }))
        .await?;
    assert_eq!(waited.metadata["status"], json!("exited"));
    assert_eq!(waited.metadata["exit_code"], json!(0));
    let total = waited.metadata["total_output_bytes"]
        .as_u64()
        .expect("total bytes");
    assert!(total > 100_000, "expected >100KB output, got {total}");
    assert_eq!(
        waited.metadata["retained_output_bytes"],
        json!(opencode_core::background_shells::BACKGROUND_OUTPUT_CAPACITY)
    );
    assert_eq!(waited.metadata["returned_output_bytes"], json!(16 * 1024));
    assert!(
        waited.metadata["dropped_output_bytes"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    assert_eq!(waited.metadata["truncated"], json!(true));
    assert!(waited.truncated);
    let content = content_of(&waited);
    assert!(content.contains("line-4999-abcdefghij"), "tail missing");
    assert!(
        !content.contains("line-0000-abcdefghij"),
        "head must be dropped"
    );
    assert!(content.contains("truncated"));

    // A smaller window returns only the requested trailing bytes.
    let small = harness
        .output(json!({ "shell_id": shell_id, "max_bytes": 1024 }))
        .await?;
    assert_eq!(small.metadata["returned_output_bytes"], json!(1024));
    assert!(small.metadata["truncated"].as_bool().unwrap_or(false));
    assert!(small.truncated);
    assert!(content_of(&small).contains("line-4999-abcdefghij"));
    assert!(!content_of(&small).contains("line-4900-abcdefghij"));

    // The whole retained ring is still only the newest 64 KiB.
    let whole = harness
        .output(json!({ "shell_id": shell_id, "max_bytes": 65536 }))
        .await?;
    assert_eq!(whole.metadata["returned_output_bytes"], json!(65536));
    assert_eq!(whole.metadata["truncated"], json!(true));
    assert!(content_of(&whole).contains("line-4999-abcdefghij"));
    assert!(!content_of(&whole).contains("line-0000-abcdefghij"));
    harness.cleanup().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completed_shell_notice_is_bounded_and_claimed_once(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let (shell_id, _pid) = harness.spawn(BIG_OUTPUT_COMMAND).await;
    let entry = BackgroundShells::global()
        .find(harness.session, harness.temp.path(), &shell_id)
        .expect("registered entry");
    let completion = tokio::time::timeout(Duration::from_secs(10), entry.wait_for_completion())
        .await
        .expect("shell completes");
    assert_eq!(completion.status, ShellStatus::Exited);
    assert_eq!(completion.exit_code, Some(0));
    assert!(!entry.notice_claimed());

    let notices = BackgroundShells::global().take_pending_notices(harness.session);
    assert_eq!(notices.len(), 1, "one notice per finished shell");
    let notice = &notices[0];
    assert_eq!(notice.shell_id, shell_id);
    assert_eq!(notice.status, ShellStatus::Exited);
    assert_eq!(notice.exit_code, Some(0));
    assert!(notice.truncated);
    assert!(
        notice.output_tail.len() <= opencode_core::background_shells::NOTICE_OUTPUT_TAIL_BYTES + 8,
        "notice tail must be bounded: {}",
        notice.output_tail.len()
    );
    assert!(notice.output_tail.contains("line-4999-abcdefghij"));
    assert!(!notice.output_tail.contains("line-0000-abcdefghij"));
    let rendered = notice.render();
    assert!(rendered.contains(&format!(
        "<background-result shell_id=\"{shell_id}\" status=\"exited\" exit_code=\"0\">"
    )));
    assert!(rendered.contains("use bash_output to read more"));
    assert!(rendered.contains("</background-result>"));
    // Claimed: a second take (for example the next step boundary) is empty.
    assert!(BackgroundShells::global()
        .take_pending_notices(harness.session)
        .is_empty());

    // The full 64 KiB tail is still readable after the notice was claimed.
    let output = harness
        .output(json!({ "shell_id": shell_id, "max_bytes": 65536 }))
        .await?;
    assert_eq!(output.metadata["returned_output_bytes"], json!(65536));
    assert!(content_of(&output).contains("line-4999-abcdefghij"));
    harness.cleanup().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Kill / timeout / cancel
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kill_terminates_process_group_including_children_and_reaps_without_orphans(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let (shell_id, shell_pid) = harness
        .spawn("echo CHILD_START; sleep 30 & echo \"CHILD=$!\"; wait")
        .await;
    let (child_pid, _first_output) = wait_for_child_pid(&harness, &shell_id).await;
    let shell_pid = shell_pid.expect("shell pid");
    assert_ne!(child_pid, shell_pid);
    #[cfg(unix)]
    {
        assert!(
            process_alive(child_pid),
            "child sleep should still be running"
        );
        assert!(process_alive(shell_pid), "shell should still be running");
    }

    let started = Instant::now();
    let killed = harness.kill(&shell_id).await?;
    let kill_elapsed = started.elapsed();
    assert!(
        kill_elapsed < Duration::from_secs(6),
        "bash_kill should return promptly, took {kill_elapsed:?}"
    );
    assert_eq!(killed.metadata["status"], json!("killed"));
    assert_eq!(killed.metadata["running"], json!(false));
    assert_eq!(killed.metadata["killed"], json!(true));
    assert!(content_of(&killed).contains("Status: killed"));
    assert!(content_of(&killed).contains("Kill result:"));
    assert!(content_of(&killed).contains("CHILD="));
    // The kill returned the final result inline, so the notice is suppressed.
    assert!(BackgroundShells::global()
        .take_pending_notices(harness.session)
        .is_empty());
    // Neither the shell leader nor the child `sleep 30` may survive as an orphan.
    assert_process_dead(shell_pid).await;
    assert_process_dead(child_pid).await;

    // Killing an already-finished shell returns the final result, not an error.
    let again = harness.kill(&shell_id).await?;
    assert_eq!(again.metadata["status"], json!("killed"));
    assert!(content_of(&again).contains("Kill result: the shell had already finished"));
    harness.cleanup().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_timeout_stops_the_shell_and_marks_it_timed_out(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let started = Instant::now();
    let output = BashTool::new()
        .execute(
            json!({ "command": "sleep 30", "background": true, "timeout_ms": 300 }),
            &harness.ctx(),
        )
        .await?;
    let shell_id = output.metadata["shell_id"]
        .as_str()
        .expect("shell id")
        .to_owned();
    let pid = output.metadata["pid"].as_u64().map(|pid| pid as u32);
    assert_eq!(output.metadata["timeout_ms"], json!(300));

    let waited = harness
        .wait(json!({ "shell_id": shell_id, "timeout_ms": 8000 }))
        .await?;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(280) && elapsed < Duration::from_secs(6),
        "timeout should stop the shell near 300 ms, took {elapsed:?}"
    );
    assert_eq!(waited.metadata["status"], json!("timed_out"));
    assert_eq!(waited.metadata["running"], json!(false));
    assert_eq!(
        waited.metadata["timed_out"],
        json!(false),
        "wait itself finished"
    );
    assert!(content_of(&waited).contains("Status: timed_out"));
    assert!(content_of(&waited).contains("Wait result: the shell finished."));
    assert!(BackgroundShells::global()
        .take_pending_notices(harness.session)
        .is_empty());
    if let Some(pid) = pid {
        assert_process_dead(pid).await;
    }
    harness.cleanup().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bash_wait_timeout_returns_running_without_killing_or_claiming(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let (shell_id, pid) = harness.spawn("sleep 1.2; printf 'eventually\\n'").await;
    let started = Instant::now();
    let waited = harness
        .wait(json!({ "shell_id": shell_id, "timeout_ms": 200 }))
        .await?;
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(180) && elapsed < Duration::from_millis(1500));
    assert_eq!(waited.metadata["status"], json!("running"));
    assert_eq!(waited.metadata["running"], json!(true));
    assert_eq!(waited.metadata["timed_out"], json!(true));
    assert!(waited.metadata["exit_code"].is_null());
    assert!(content_of(&waited).contains("Wait result: still running"));
    assert!(content_of(&waited).contains("No notice was claimed"));
    // Still running and unclaimed: the notice will still fire on exit.
    let entry = BackgroundShells::global()
        .find(harness.session, harness.temp.path(), &shell_id)
        .expect("entry");
    assert_eq!(entry.status(), ShellStatus::Running);
    assert!(!entry.notice_claimed());
    // A second wait picks up the real result and claims the notice.
    let waited = harness
        .wait(json!({ "shell_id": shell_id, "timeout_ms": 5000 }))
        .await?;
    assert_eq!(waited.metadata["status"], json!("exited"));
    assert_eq!(waited.metadata["timed_out"], json!(false));
    assert!(output_body(content_of(&waited)).contains("eventually"));
    assert!(BackgroundShells::global()
        .take_pending_notices(harness.session)
        .is_empty());
    assert_process_dead(pid.expect("pid")).await;
    harness.cleanup().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_a_turn_does_not_kill_a_background_shell_but_cancels_waits(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let (shell_id, _pid) = harness.spawn("printf 'survives-cancel\\n'; sleep 30").await;
    // Let the first output arrive.
    let _ = wait_for_output(&harness, &shell_id, "survives-cancel").await;

    // A cancelled wait returns Cancelled instead of blocking or claiming.
    let cancel = CancellationToken::new();
    let cancelling_ctx = context_for(
        harness.temp.path(),
        harness.session,
        Arc::clone(&harness.requester),
        AgentMode::Build,
        cancel.clone(),
    );
    cancel.cancel();
    let error = BashWaitTool::new()
        .execute(
            json!({ "shell_id": shell_id, "timeout_ms": 5000 }),
            &cancelling_ctx,
        )
        .await
        .expect_err("a cancelled wait must return Cancelled");
    assert!(matches!(error, ToolError::Cancelled), "{error:?}");

    // The shell survives the cancelled turn; a fresh context can still read it.
    let output = harness
        .output(json!({ "shell_id": shell_id, "max_bytes": 4096 }))
        .await?;
    assert_eq!(output.metadata["status"], json!("running"));
    assert!(output_body(content_of(&output)).contains("survives-cancel"));

    // A cancelled spawn is refused before any process is started.
    let denied = BashTool::new()
        .execute(
            json!({ "command": "echo never-starts", "background": true }),
            &cancelling_ctx,
        )
        .await
        .expect_err("a cancelled spawn must be refused");
    assert!(matches!(denied, ToolError::Cancelled), "{denied:?}");
    assert_eq!(BackgroundShells::global().len(harness.session), 1);

    // Cleanup through a non-cancelled context.
    let killed = harness.kill(&shell_id).await?;
    assert_eq!(killed.metadata["status"], json!("killed"));
    harness.cleanup().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Permissions + Plan/Explore
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_ask_deny_and_plan_mode_are_enforced_for_all_background_tools(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();

    // --- Deny: bash background is refused before spawning anything.
    let deny = Arc::new(StubPermissionRequester::new(PermissionDecision::Deny));
    let deny_ctx = context_for(
        harness.temp.path(),
        harness.session,
        Arc::clone(&deny),
        AgentMode::Build,
        CancellationToken::new(),
    );
    let error = BashTool::new()
        .execute(
            json!({ "command": "echo denied", "background": true }),
            &deny_ctx,
        )
        .await
        .expect_err("denied spawn");
    assert!(
        matches!(
            error,
            ToolError::PermissionDenied {
                action: PermissionAction::Shell,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(deny.recorded().len(), 1);
    assert_eq!(deny.recorded()[0].action, PermissionAction::Shell);
    assert_eq!(deny.recorded()[0].target, "echo denied");
    assert!(
        BackgroundShells::global().list(harness.session).is_empty(),
        "a denied spawn must not register a shell"
    );

    // --- Allow spawn, then deny output/wait/kill individually.
    let (shell_id, _pid) = harness.spawn("sleep 30").await;
    for (tool, target) in [
        ("bash_output", format!("bash_output {shell_id}")),
        ("bash_wait", format!("bash_wait {shell_id}")),
        ("bash_kill", format!("bash_kill {shell_id}")),
    ] {
        let recorded_before = deny.recorded().len();
        let error = match tool {
            "bash_output" => BashOutputTool::new()
                .execute(json!({ "shell_id": shell_id }), &deny_ctx)
                .await
                .expect_err("denied output"),
            "bash_wait" => BashWaitTool::new()
                .execute(json!({ "shell_id": shell_id }), &deny_ctx)
                .await
                .expect_err("denied wait"),
            _ => BashKillTool::new()
                .execute(json!({ "shell_id": shell_id }), &deny_ctx)
                .await
                .expect_err("denied kill"),
        };
        assert!(
            matches!(
                error,
                ToolError::PermissionDenied {
                    action: PermissionAction::Shell,
                    ..
                }
            ),
            "{tool}: {error:?}"
        );
        let requests = deny.recorded();
        assert_eq!(
            requests.len(),
            recorded_before + 1,
            "{tool} asks permission"
        );
        assert_eq!(
            requests.last().expect("request").target,
            target,
            "{tool} target"
        );
    }
    // A denied kill must not stop the shell.
    let still = harness.output(json!({ "shell_id": shell_id })).await?;
    assert_eq!(still.metadata["status"], json!("running"));

    // --- Plan and Explore are read-only: every background tool is rejected
    // before permission or any registry access.
    for mode in [AgentMode::Plan, AgentMode::Explore] {
        let plan_requester = Arc::new(StubPermissionRequester::new(PermissionDecision::Allow));
        let plan_ctx = context_for(
            harness.temp.path(),
            harness.session,
            Arc::clone(&plan_requester),
            mode,
            CancellationToken::new(),
        );
        for (name, error) in [
            (
                "bash background",
                BashTool::new()
                    .execute(
                        json!({ "command": "echo no", "background": true }),
                        &plan_ctx,
                    )
                    .await
                    .expect_err("plan spawn"),
            ),
            (
                "bash_output",
                BashOutputTool::new()
                    .execute(json!({ "shell_id": shell_id }), &plan_ctx)
                    .await
                    .expect_err("plan output"),
            ),
            (
                "bash_wait",
                BashWaitTool::new()
                    .execute(json!({ "shell_id": shell_id }), &plan_ctx)
                    .await
                    .expect_err("plan wait"),
            ),
            (
                "bash_kill",
                BashKillTool::new()
                    .execute(json!({ "shell_id": shell_id }), &plan_ctx)
                    .await
                    .expect_err("plan kill"),
            ),
        ] {
            assert!(
                matches!(error, ToolError::Unsupported(_)),
                "{name} in {mode:?} must be rejected as read-only: {error:?}"
            );
        }
        assert!(
            plan_requester.recorded().is_empty(),
            "{mode:?} background tools must not ask permission"
        );
    }
    // The allowed kill still works afterwards.
    let killed = harness.kill(&shell_id).await?;
    assert_eq!(killed.metadata["status"], json!("killed"));
    harness.cleanup().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Isolation + malformed / unknown ids
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shells_are_isolated_by_session_and_workspace_and_bad_ids_are_clean_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let (shell_id, _pid) = harness
        .spawn("printf 'session-a-secret\\n'; sleep 30")
        .await;
    let _ = wait_for_output(&harness, &shell_id, "session-a-secret").await;

    // Another session in the same workspace cannot read/wait/kill session A's shell.
    let other_session = Uuid::new_v4();
    let other_requester = Arc::new(StubPermissionRequester::new(PermissionDecision::Allow));
    let other_ctx = context_for(
        harness.temp.path(),
        other_session,
        Arc::clone(&other_requester),
        AgentMode::Build,
        CancellationToken::new(),
    );
    for (label, result) in [
        (
            "output",
            BashOutputTool::new()
                .execute(json!({ "shell_id": shell_id }), &other_ctx)
                .await,
        ),
        (
            "wait",
            BashWaitTool::new()
                .execute(
                    json!({ "shell_id": shell_id, "timeout_ms": 500 }),
                    &other_ctx,
                )
                .await,
        ),
        (
            "kill",
            BashKillTool::new()
                .execute(json!({ "shell_id": shell_id }), &other_ctx)
                .await,
        ),
    ] {
        let error = result.expect_err("cross-session access must fail");
        assert!(
            matches!(error, ToolError::NotFound(_)),
            "{label}: {error:?}"
        );
        let text = error.to_string();
        assert!(!text.contains("session-a-secret"), "no output leak: {text}");
    }
    // The cross-session lookup asked permission for its own target, then failed
    // cleanly without touching the shell.
    assert_eq!(other_requester.recorded().len(), 3);

    // Same session id but a different workspace root also cannot reach it.
    let other_workspace = TempDir::new()?;
    let cross_workspace_ctx = context_for(
        other_workspace.path(),
        harness.session,
        Arc::clone(&harness.requester),
        AgentMode::Build,
        CancellationToken::new(),
    );
    let error = BashOutputTool::new()
        .execute(json!({ "shell_id": shell_id }), &cross_workspace_ctx)
        .await
        .expect_err("cross-workspace access must fail");
    assert!(matches!(error, ToolError::NotFound(_)), "{error:?}");

    // Malformed ids are rejected as invalid input before any lookup.
    for bad in [
        "",
        "nope",
        "sh_123",
        "sh_ZZZZZZZZ",
        "sh_123456789",
        "bash-1",
        "sh_1234567g",
    ] {
        let error = harness
            .output(json!({ "shell_id": bad }))
            .await
            .expect_err("malformed id");
        assert!(
            matches!(error, ToolError::InvalidInput(_)),
            "`{bad}`: {error:?}"
        );
        let error = harness
            .wait(json!({ "shell_id": bad, "timeout_ms": 100 }))
            .await
            .expect_err("malformed id");
        assert!(
            matches!(error, ToolError::InvalidInput(_)),
            "`{bad}`: {error:?}"
        );
        let error = harness.kill(bad).await.expect_err("malformed id");
        assert!(
            matches!(error, ToolError::InvalidInput(_)),
            "`{bad}`: {error:?}"
        );
    }

    // A well-formed but unknown id is a clean NotFound error.
    let error = harness
        .output(json!({ "shell_id": "sh_deadbeef" }))
        .await
        .expect_err("unknown id");
    assert!(matches!(error, ToolError::NotFound(_)), "{error:?}");
    let error = harness
        .wait(json!({ "shell_id": "sh_deadbeef", "timeout_ms": 100 }))
        .await
        .expect_err("unknown id");
    assert!(matches!(error, ToolError::NotFound(_)), "{error:?}");
    let error = harness.kill("sh_deadbeef").await.expect_err("unknown id");
    assert!(matches!(error, ToolError::NotFound(_)), "{error:?}");

    // The original shell is untouched and still readable/controllable.
    let output = harness.output(json!({ "shell_id": shell_id })).await?;
    assert_eq!(output.metadata["status"], json!("running"));
    assert!(output_body(content_of(&output)).contains("session-a-secret"));
    // Malformed arguments keep the frozen `InvalidArguments` shape.
    let error = BashOutputTool::new()
        .execute(json!({ "shell_id": 42 }), &harness.ctx())
        .await
        .expect_err("bad arg type");
    assert!(matches!(error, ToolError::InvalidArguments(_)), "{error:?}");
    let error = BashWaitTool::new()
        .execute(
            json!({ "shell_id": shell_id, "timeout_ms": 0 }),
            &harness.ctx(),
        )
        .await
        .expect_err("zero wait timeout");
    assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");
    let error = BashOutputTool::new()
        .execute(
            json!({ "shell_id": shell_id, "max_bytes": 0 }),
            &harness.ctx(),
        )
        .await
        .expect_err("zero max_bytes");
    assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");
    let error = BashTool::new()
        .execute(
            json!({ "command": "echo hi", "background": true, "timeout_ms": 0 }),
            &harness.ctx(),
        )
        .await
        .expect_err("zero background timeout");
    assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");

    let killed = harness.kill(&shell_id).await?;
    assert_eq!(killed.metadata["status"], json!("killed"));
    harness.cleanup().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Concurrency + shutdown cleanup
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_background_shells_capture_independent_output_and_exit_codes(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let first = harness
        .spawn("sleep 0.6; printf 'shell-one\\n'; exit 0")
        .await
        .0;
    let second = harness
        .spawn("sleep 0.7; printf 'shell-two\\n'; exit 3")
        .await
        .0;
    let third = harness
        .spawn("sleep 0.8; printf 'shell-three\\n'; exit 0")
        .await
        .0;
    assert_eq!(BackgroundShells::global().len(harness.session), 3);

    let started = Instant::now();
    let (one, two, three) = tokio::join!(
        harness.wait(json!({ "shell_id": first, "timeout_ms": 8000 })),
        harness.wait(json!({ "shell_id": second, "timeout_ms": 8000 })),
        harness.wait(json!({ "shell_id": third, "timeout_ms": 8000 })),
    );
    let elapsed = started.elapsed();
    let (one, two, three) = (one?, two?, three?);
    assert!(
        elapsed < Duration::from_millis(2_000),
        "three ~0.7s shells should run and wait concurrently, took {elapsed:?}"
    );
    assert_eq!(one.metadata["exit_code"], json!(0));
    assert_eq!(two.metadata["exit_code"], json!(3));
    assert_eq!(three.metadata["exit_code"], json!(0));
    assert!(content_of(&one).contains("shell-one"));
    assert!(!content_of(&one).contains("shell-two"));
    assert!(content_of(&two).contains("shell-two"));
    assert!(content_of(&three).contains("shell-three"));
    // All three wait results claimed their own notices.
    assert!(BackgroundShells::global()
        .take_pending_notices(harness.session)
        .is_empty());
    harness.cleanup().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_shutdown_kills_running_shells_and_clears_registry(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let (shell_id, pid) = harness.spawn("sleep 30").await;
    let finished = harness.spawn("printf 'already-done\\n'").await.0;
    let _ = harness
        .wait(json!({ "shell_id": finished, "timeout_ms": 5000 }))
        .await?;
    assert_eq!(BackgroundShells::global().len(harness.session), 2);

    let killed = BackgroundShells::global()
        .shutdown_workspace(harness.temp.path(), Duration::from_secs(6))
        .await;
    assert_eq!(killed, 1, "only the running shell counts as killed");
    assert!(
        BackgroundShells::global().is_empty(harness.session),
        "shutdown clears running and finished entries for the workspace"
    );
    let error = harness
        .output(json!({ "shell_id": shell_id }))
        .await
        .expect_err("shut-down shell must be gone");
    assert!(matches!(error, ToolError::NotFound(_)), "{error:?}");
    if let Some(pid) = pid {
        assert_process_dead(pid).await;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// T90: full log files under the state-dir root
// ---------------------------------------------------------------------------

/// Spawn a background shell with an enabled full-log root.
async fn spawn_with_logs(
    harness: &ShellHarness,
    log_root: &Path,
    command: &str,
) -> Result<opencode_core::ToolOutput, ToolError> {
    BashTool::with_log_root(log_root)
        .execute(
            json!({ "command": command, "background": true }),
            &harness.ctx(),
        )
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_log_records_exact_output_with_private_mode_and_is_referenced_everywhere(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let log_root = harness
        .temp
        .path()
        .join("state-home")
        .join("opencode-rs")
        .join("background-shells");
    let spawned = spawn_with_logs(&harness, &log_root, "printf 'alpha\\nbeta\\n'").await?;
    let shell_id = spawned.metadata["shell_id"]
        .as_str()
        .expect("shell id")
        .to_owned();
    let expected_path = log_root
        .join(harness.session.to_string())
        .join(format!("{shell_id}.log"));
    let normalized = opencode_core::normalize_path(&expected_path);
    assert_eq!(spawned.metadata["log_path"], json!(normalized));
    assert_eq!(
        spawned.metadata["log_cap_bytes"],
        json!(opencode_core::background_shells::BACKGROUND_LOG_CAP_BYTES)
    );
    let spawn_content = content_of(&spawned);
    assert!(
        spawn_content.contains(&format!("Full log: {normalized}\n")),
        "spawn output names the full log: {spawn_content}"
    );
    assert!(spawn_content.contains("full output is written to the log file"));
    assert!(!spawn_content.contains("no full log file is written"));

    // Wait for the shell to finish through the registry (so the notice stays
    // unclaimed for the notice assertions below).
    let entry = BackgroundShells::global()
        .find(harness.session, harness.temp.path(), &shell_id)
        .expect("registered entry");
    let completion = tokio::time::timeout(Duration::from_secs(8), entry.wait_for_completion())
        .await
        .expect("shell exits");
    assert_eq!(completion.status, ShellStatus::Exited);
    assert_eq!(completion.exit_code, Some(0));

    // The full log is the exact decoded stdout bytes (single stream, no
    // normalization/ANSI change on plain text), at the state-dir path.
    let bytes = std::fs::read(&expected_path).expect("read full log");
    assert_eq!(String::from_utf8(bytes)?, "alpha\nbeta\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = std::fs::metadata(&expected_path)?.permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600, "full log file must be owner-only");
        let session_dir_mode = std::fs::metadata(expected_path.parent().expect("session dir"))?
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(session_dir_mode, 0o700, "session log dir must be 0700");
        let root_mode = std::fs::metadata(&log_root)?.permissions().mode() & 0o777;
        assert_eq!(root_mode, 0o700, "log root must be 0700");
    }

    // bash_output (pure read) reports the path and does not claim the notice.
    let output = harness
        .output(json!({ "shell_id": shell_id, "max_bytes": 1024 }))
        .await?;
    assert!(content_of(&output).contains(&format!("Full log: {normalized}\n")));
    assert!(content_of(&output).contains("alpha"));
    assert_eq!(output.metadata["log_path"], json!(normalized));
    assert_eq!(
        BackgroundShells::global().pending_notice_count(harness.session),
        1
    );

    // The completion notice carries the bounded tail and the full-log path.
    let notices = BackgroundShells::global().take_pending_notices(harness.session);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].log_path.as_deref(), Some(normalized.as_str()));
    let rendered = notices[0].render();
    assert!(
        rendered.contains(&format!("Full log: {normalized}\n")),
        "{rendered}"
    );
    assert!(rendered.contains("alpha\nbeta"));

    // bash_wait and bash_kill also include the full-log path in their final
    // results.
    let waited = harness
        .wait(json!({ "shell_id": shell_id, "timeout_ms": 5000 }))
        .await?;
    assert!(content_of(&waited).contains(&format!("Full log: {normalized}\n")));
    assert_eq!(waited.metadata["log_path"], json!(normalized));
    let killed = harness.kill(&shell_id).await?;
    assert!(content_of(&killed).contains(&format!("Full log: {normalized}\n")));
    assert_eq!(killed.metadata["log_path"], json!(normalized));

    // A second shell with interleaved stderr: the raw log keeps both streams,
    // while the decoded tail strips ANSI exactly like bash_output.
    let started = spawn_with_logs(
        &harness,
        &log_root,
        "printf 'out-line\\n'; printf 'err-line\\n' >&2; awk 'BEGIN { printf \"\\033[31mred\\033[0m\\n\" }'",
    )
    .await?;
    let second_id = started.metadata["shell_id"]
        .as_str()
        .expect("second shell id")
        .to_owned();
    let waited = harness
        .wait(json!({ "shell_id": second_id, "timeout_ms": 8000 }))
        .await?;
    let second_path = log_root
        .join(harness.session.to_string())
        .join(format!("{second_id}.log"));
    let second_log = std::fs::read_to_string(&second_path)?;
    assert!(second_log.contains("out-line\n"), "log: {second_log:?}");
    assert!(second_log.contains("err-line\n"), "log: {second_log:?}");
    assert!(
        second_log.contains("\u{1b}[31mred\u{1b}[0m"),
        "the full log is raw capture with ANSI preserved: {second_log:?}"
    );
    let second_content = content_of(&waited);
    assert!(second_content.contains("out-line"));
    assert!(second_content.contains("err-line"));
    assert!(
        second_content.contains("\nred\n"),
        "bash_wait strips ANSI: {second_content}"
    );
    assert!(
        !second_content.contains("\u{1b}["),
        "the model-visible wait output stays ANSI-stripped"
    );

    // Session shutdown/delete removes the session's log directory and files.
    let session_dir = log_root.join(harness.session.to_string());
    assert!(session_dir.is_dir());
    harness.cleanup().await;
    assert!(!session_dir.exists(), "cleanup removes the session log dir");
    Ok(())
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn full_log_is_capped_at_8_mib_with_one_truncation_marker(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let log_root = harness
        .temp
        .path()
        .join("state-home")
        .join("opencode-rs")
        .join("background-shells");
    // 9,000,000 bytes of output: > 8 MiB cap, still small enough to finish fast.
    let spawned = spawn_with_logs(
        &harness,
        &log_root,
        "printf 'LOG_START\\n'; yes x | head -c 9000000; printf '\\nLOG_END\\n'",
    )
    .await?;
    let shell_id = spawned.metadata["shell_id"]
        .as_str()
        .expect("shell id")
        .to_owned();
    let waited = harness
        .wait(json!({ "shell_id": shell_id, "timeout_ms": 30000 }))
        .await?;
    assert!(
        content_of(&waited).contains("LOG_END"),
        "tail keeps newest bytes"
    );
    assert_eq!(waited.metadata["status"], json!("exited"));
    assert_eq!(waited.metadata["truncated"], json!(true));
    assert!(
        content_of(&waited).contains("earlier output is in the full log file"),
        "truncated tail points at the full log"
    );

    let path = log_root
        .join(harness.session.to_string())
        .join(format!("{shell_id}.log"));
    let cap = opencode_core::background_shells::BACKGROUND_LOG_CAP_BYTES;
    let marker = opencode_core::background_shells::BACKGROUND_LOG_TRUNCATION_MARKER;
    let metadata = std::fs::metadata(&path)?;
    assert_eq!(
        metadata.len() as usize,
        cap + marker.len(),
        "file is exactly the 8 MiB cap plus the one-time truncation marker"
    );
    let log = std::fs::read_to_string(&path)?;
    assert!(
        log.starts_with("LOG_START\n"),
        "log starts at the first byte"
    );
    assert!(log.ends_with(marker), "log ends with the truncation marker");
    assert!(
        !log.contains("LOG_END"),
        "output after the cap is not recorded in the log"
    );
    assert_eq!(
        log.matches("log truncated").count(),
        1,
        "marker written once"
    );
    // The in-memory tail (last 64 KiB) still carries the newest output.
    let output = harness
        .output(json!({ "shell_id": shell_id, "max_bytes": 65536 }))
        .await?;
    assert!(content_of(&output).contains("LOG_END"));
    assert_eq!(output.metadata["truncated"], json!(true));
    assert_eq!(
        output.metadata["total_output_bytes"].as_u64().unwrap_or(0),
        9_000_019,
        "total output bytes still counted beyond the log cap"
    );
    harness.cleanup().await;
    assert!(!path.exists());
    Ok(())
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_log_creation_failures_are_graceful_and_symlinks_are_refused(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let victim = harness.temp.path().join("victim");
    std::fs::create_dir_all(&victim)?;

    // 1. The log root is a regular file: log creation fails, the shell still runs.
    let as_file = harness.temp.path().join("not-a-dir");
    std::fs::write(&as_file, b"file")?;
    let spawned = spawn_with_logs(
        &harness,
        &as_file,
        "sleep 0.05; printf 'NO_LOG_STILL_RUNS\\n'",
    )
    .await?;
    assert!(spawned.metadata["log_path"].is_null());
    assert!(!content_of(&spawned).contains("Full log:"));
    assert!(content_of(&spawned).contains("no full log file is written"));
    let shell_id = spawned.metadata["shell_id"]
        .as_str()
        .expect("shell id")
        .to_owned();
    let waited = harness
        .wait(json!({ "shell_id": shell_id, "timeout_ms": 5000 }))
        .await?;
    assert!(content_of(&waited).contains("NO_LOG_STILL_RUNS"));
    assert!(waited.metadata["log_path"].is_null());
    assert!(!content_of(&waited).contains("Full log:"));
    harness.cleanup().await;

    // 2. The log root is a symlink: refused, nothing is written through it.
    let symlink_root = harness.temp.path().join("linked-root");
    std::os::unix::fs::symlink(&victim, &symlink_root)?;
    let spawned = spawn_with_logs(&harness, &symlink_root, "printf 'SYMLINK_REFUSED\\n'").await?;
    assert!(spawned.metadata["log_path"].is_null());
    assert!(!content_of(&spawned).contains("Full log:"));
    let shell_id = spawned.metadata["shell_id"]
        .as_str()
        .expect("shell id")
        .to_owned();
    let waited = harness
        .wait(json!({ "shell_id": shell_id, "timeout_ms": 5000 }))
        .await?;
    assert!(content_of(&waited).contains("SYMLINK_REFUSED"));
    assert!(
        std::fs::read_dir(&victim)?.next().is_none(),
        "a symlinked log root must not receive any file"
    );
    harness.cleanup().await;

    // 3. A symlinked per-session directory is refused as well.
    let safe_root = harness.temp.path().join("safe-root");
    std::fs::create_dir_all(&safe_root)?;
    let session_dir = safe_root.join(harness.session.to_string());
    std::os::unix::fs::symlink(&victim, &session_dir)?;
    let spawned =
        spawn_with_logs(&harness, &safe_root, "printf 'SESSION_SYMLINK_REFUSED\\n'").await?;
    assert!(spawned.metadata["log_path"].is_null());
    assert!(!content_of(&spawned).contains("Full log:"));
    let shell_id = spawned.metadata["shell_id"]
        .as_str()
        .expect("shell id")
        .to_owned();
    let waited = harness
        .wait(json!({ "shell_id": shell_id, "timeout_ms": 5000 }))
        .await?;
    assert!(content_of(&waited).contains("SESSION_SYMLINK_REFUSED"));
    assert!(
        std::fs::read_dir(&victim)?.next().is_none(),
        "a symlinked session dir must not receive any file"
    );
    harness.cleanup().await;
    Ok(())
}
