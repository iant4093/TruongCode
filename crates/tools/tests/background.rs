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

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };

    // SAFETY: query only the liveness of the process captured by this test.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        let error = std::io::Error::last_os_error();
        assert_eq!(
            error.raw_os_error(),
            Some(ERROR_INVALID_PARAMETER as i32),
            "{error}"
        );
        return false;
    }
    // SAFETY: the owned handle is valid until the matching CloseHandle.
    let status = unsafe { WaitForSingleObject(handle, 0) };
    unsafe { CloseHandle(handle) };
    assert!(matches!(status, WAIT_OBJECT_0 | WAIT_TIMEOUT));
    status == WAIT_TIMEOUT
}

/// Poll until `pid` is gone (reaped), failing the test after 4 seconds.
async fn assert_process_dead(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        if !process_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!process_alive(pid), "process {pid} is still alive");
}

#[cfg(unix)]
fn script(unix: &str, _case: &str) -> String {
    unix.to_owned()
}

// Windows has no POSIX sleep, printf or awk. Run this same test binary as
// a real cmd child for precise timing and byte fixtures. Silence libtest's
// stdout so the shell captures exactly what the fixture writes to stderr.
#[cfg(windows)]
fn script(_unix: &str, case: &str) -> String {
    let exe = std::env::current_exe().unwrap();
    format!(
        r#"set "TC_BG_FIXTURE={case}" && "{}" --exact windows_shell_fixture --nocapture >NUL"#,
        exe.display()
    )
}

#[cfg(windows)]
#[test]
fn windows_shell_fixture() {
    use std::io::Write;
    let Ok(case) = std::env::var("TC_BG_FIXTURE") else {
        return;
    };
    let pause = |ms| std::thread::sleep(Duration::from_millis(ms));
    let write = |s: &str| std::io::stderr().write_all(s.as_bytes()).unwrap();
    match case.as_str() {
        "delayed" => {
            pause(1000);
            write("BG_ONE_DONE\n");
        }
        "chunks" => {
            pause(250);
            write("first-chunk\n");
            pause(1000);
            write("second-chunk\n");
        }
        "late" => {
            pause(400);
            write("late-output\n");
        }
        "eventually" => {
            pause(1200);
            write("eventually\n");
        }
        "cancel" => {
            write("survives-cancel\n");
            pause(30000);
        }
        "private" => {
            write("session-a-secret\n");
            pause(30000);
        }
        "long" => pause(30000),
        "handoff" => {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open("launches")
                .unwrap();
            writeln!(file, "started").unwrap();
            write("early\nprivate-");
            std::fs::write("ready", "").unwrap();
            let deadline = Instant::now() + Duration::from_secs(15);
            while !Path::new("release").exists() {
                assert!(Instant::now() < deadline, "test fixture release timeout");
                pause(10);
            }
            write("handoff-secret\nlate\n");
            std::process::exit(7);
        }
        "child" => {
            write(&format!("CHILD_START\nCHILD={}\n", std::process::id()));
            pause(30000);
        }
        "one" => {
            pause(600);
            write("shell-one\n");
        }
        "two" => {
            pause(700);
            write("shell-two\n");
            std::process::exit(3);
        }
        "three" => {
            pause(800);
            write("shell-three\n");
        }
        "lines" => {
            let mut output = String::new();
            for index in 0..5000 {
                output.push_str(&format!("line-{index:04}-abcdefghij\n"));
            }
            write(&output);
        }
        "alpha" => write("alpha\nbeta\n"),
        "out" => write("out-line\n"),
        "err" => write("err-line\n\x1b[31mred\x1b[0m\n"),
        "environment" => {
            let key =
                std::env::var("TRUONGCODE_BG_TEST_ONLY_API_KEY").unwrap_or_else(|_| "unset".into());
            let keep = std::env::var("TRUONGCODE_BG_TEST_KEEP").unwrap();
            let pwd = std::env::current_dir().unwrap().canonicalize().unwrap();
            write(&format!("key={key} keep={keep} pwd={}\n", pwd.display()));
        }
        _ => panic!("unknown fixture {case}"),
    }
}

fn long_running() -> String {
    script("sleep 30", "long")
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
    assert!(definition.description.contains("Subagent shells stop"));
    let background = definition.parameters["properties"]["background"]["description"]
        .as_str()
        .unwrap();
    assert!(background.contains("Only a primary chat"));
    assert!(background.contains("subagents"));
    assert!(opencode_core::background_shells::BACKGROUND_SHELLS_PROMPT
        .contains("before the worker returns"));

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
            json!({ "command": "echo foreground-ok", "timeout_ms": 5000 }),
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
    let command = script("sleep 1; echo BG_ONE_DONE", "delayed");
    let started = Instant::now();
    let output = BashTool::new()
        .execute(
            json!({ "command": command, "background": true }),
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
    assert!(
        content.contains(&opencode_core::background_shells::command_preview(
            &command, 200
        ))
    );
    assert_eq!(output.metadata["command"], command);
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
    assert_eq!(harness.requester.recorded()[0].target, command);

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
        .spawn(&script(
            "sleep 0.25; printf 'first-chunk\\n'; sleep 1; printf 'second-chunk\\n'",
            "chunks",
        ))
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
    let (shell_id, _pid) = harness
        .spawn(&script("sleep 0.4; printf 'late-output\\n'", "late"))
        .await;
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
                "command": script("printf 'key=%s keep=%s pwd=%s\\n' \"${TRUONGCODE_BG_TEST_ONLY_API_KEY:-unset}\" \"${TRUONGCODE_BG_TEST_KEEP:-unset}\" \"$(pwd)\"", "environment"),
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

fn big_output_command() -> String {
    script(
        "awk 'BEGIN { for (i = 0; i < 5000; i++) printf \"line-%04d-abcdefghij\\n\", i }'",
        "lines",
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_output_is_a_bounded_tail_with_truncation_flags(
) -> Result<(), Box<dyn std::error::Error>> {
    let harness = ShellHarness::new();
    let (shell_id, _pid) = harness.spawn(&big_output_command()).await;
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
    let (shell_id, _pid) = harness.spawn(&big_output_command()).await;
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
        .spawn(&script(
            "echo CHILD_START; sleep 30 & echo \"CHILD=$!\"; wait",
            "child",
        ))
        .await;
    let (child_pid, _first_output) = wait_for_child_pid(&harness, &shell_id).await;
    let shell_pid = shell_pid.expect("shell pid");
    assert_ne!(child_pid, shell_pid);
    assert!(
        process_alive(child_pid),
        "child sleep should still be running"
    );
    assert!(process_alive(shell_pid), "shell should still be running");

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
            json!({ "command": long_running(), "background": true, "timeout_ms": 300 }),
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
    let (shell_id, pid) = harness
        .spawn(&script("sleep 1.2; printf 'eventually\\n'", "eventually"))
        .await;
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
    let (shell_id, _pid) = harness
        .spawn(&script("printf 'survives-cancel\\n'; sleep 30", "cancel"))
        .await;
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
    let (shell_id, _pid) = harness.spawn(&long_running()).await;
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
        .spawn(&script("printf 'session-a-secret\\n'; sleep 30", "private"))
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
        .spawn(&script("sleep 0.6; printf 'shell-one\\n'; exit 0", "one"))
        .await
        .0;
    let second = harness
        .spawn(&script("sleep 0.7; printf 'shell-two\\n'; exit 3", "two"))
        .await
        .0;
    let third = harness
        .spawn(&script(
            "sleep 0.8; printf 'shell-three\\n'; exit 0",
            "three",
        ))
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
    let (shell_id, pid) = harness.spawn(&long_running()).await;
    let finished = harness.spawn("echo already-done").await.0;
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
    let spawned = spawn_with_logs(
        &harness,
        &log_root,
        &script("printf 'alpha\\nbeta\\n'", "alpha"),
    )
    .await?;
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
    #[cfg(unix)]
    let command = "printf 'out-line\\n'; printf 'err-line\\n' >&2; awk 'BEGIN { printf \"\\033[31mred\\033[0m\\n\" }'";
    #[cfg(windows)]
    let command = &format!("({}) 2>&1 & {}", script("", "out"), script("", "err"));
    let started = spawn_with_logs(&harness, &log_root, command).await?;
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
    let first_page = harness
        .output(json!({"shell_id":shell_id,"offset":1,"limit":1}))
        .await?;
    assert_eq!(first_page.content.lines().next(), Some("LOG_START"));
    assert_eq!(first_page.metadata["next_offset"], 2);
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

#[tokio::test]
#[cfg(windows)]
async fn windows_cmd_keeps_quoted_paths_and_yielded_children_are_reaped() {
    let h = ShellHarness::new();
    let done = BashTool::new()
        .execute(
            json!({"command": "echo quoted>\"file with spaces.txt\" & exit /b 7", "yield_ms":5000}),
            &h.ctx(),
        )
        .await
        .unwrap();
    assert_eq!(done.metadata["exit_code"], 7);
    assert_eq!(
        std::fs::read_to_string(h.temp.path().join("file with spaces.txt"))
            .unwrap()
            .trim(),
        "quoted"
    );
    let started = BashTool::new()
        .execute(
            json!({"command":script("", "child"),"yield_ms":25}),
            &h.ctx(),
        )
        .await
        .unwrap();
    let id = started.metadata["shell_id"].as_str().unwrap();
    let (child, _) = wait_for_child_pid(&h, id).await;
    assert!(process_alive(child));
    h.kill(id).await.unwrap();
    assert_process_dead(child).await;
    h.cleanup().await;
}

#[tokio::test]
async fn wait_any_returns_one_completion_once_and_leaves_other_notices_intact() {
    use opencode_core::background_shells::{ShellCompletion, ShellEntry};
    let h = ShellHarness::new();
    let registry = BackgroundShells::global();
    let register = |root: &Path| {
        let entry = Arc::new(ShellEntry::new(h.session, root, "fixture", None));
        registry.register(entry.clone()).unwrap();
        entry
    };
    let a = register(h.temp.path());
    let b = register(h.temp.path());
    let other = TempDir::new().unwrap();
    let foreign = register(other.path());
    let finish = |entry: &ShellEntry| {
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: opencode_core::now_millis(),
        })
    };
    finish(&foreign);
    let args = json!({"shell_id":"any","timeout_ms":5000});
    let first = h.wait(args.clone());
    tokio::pin!(first);
    tokio::select! {
        biased;
        _=&mut first=>panic!("foreign workspace must not satisfy the wait"),
        _=tokio::task::yield_now()=>{}
    }
    finish(&b);
    let done = first.await.unwrap();
    assert_eq!(done.metadata["shell_id"], b.id());
    assert!(b.notice_claimed() && !a.notice_claimed() && !foreign.notice_claimed());
    assert_eq!(
        h.requester
            .recorded()
            .iter()
            .map(|r| r.target.clone())
            .collect::<Vec<_>>(),
        vec![
            format!("bash_wait {}", a.id()),
            format!("bash_wait {}", b.id())
        ]
    );
    finish(&a);
    assert_eq!(
        h.wait(args.clone()).await.unwrap().metadata["shell_id"],
        a.id()
    );
    assert_eq!(h.wait(args).await.unwrap().metadata["status"], "idle");
    assert!(!foreign.notice_claimed());
    h.cleanup().await;
}

#[tokio::test]
async fn wait_any_timeout_denial_and_cancellation_never_consume_a_notice() {
    let h = ShellHarness::new();
    let (id, _) = h.spawn(&long_running()).await;
    let entry = BackgroundShells::global()
        .find(h.session, h.temp.path(), &id)
        .unwrap();
    let args = json!({"shell_id":"any","timeout_ms":10});
    let timeout = h.wait(args.clone()).await.unwrap();
    assert_eq!(timeout.metadata["timed_out"], true);
    assert!(timeout.content.contains(&id));
    let ctx = context_for(
        h.temp.path(),
        h.session,
        Arc::new(StubPermissionRequester::new(PermissionDecision::Deny)),
        AgentMode::Build,
        CancellationToken::new(),
    );
    assert!(matches!(
        BashWaitTool::new().execute(args.clone(), &ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    h.cancel.cancel();
    assert!(matches!(h.wait(args).await, Err(ToolError::Cancelled)));
    assert!(entry.status().is_running() && !entry.notice_claimed());
    h.cleanup().await;
}

#[tokio::test]
async fn inventory_lists_only_unclaimed_session_jobs_with_redacted_bounded_previews() {
    use opencode_core::background_shells::{ShellCompletion, ShellEntry};

    let h = ShellHarness::new();
    let registry = BackgroundShells::global();
    let empty = h.output(json!({"shell_id":"list"})).await.unwrap();
    assert_eq!(empty.metadata["count"], 0);
    assert_eq!(h.requester.recorded()[0].target, "bash_output list");
    let add = |session, root: &Path, command: &str| {
        let entry = Arc::new(ShellEntry::new(session, root, command, Some(123)));
        registry.register(entry.clone()).unwrap();
        entry
    };
    let secret = "sensitive-value-at-preview-boundary";
    let command = format!("echo\n{} {secret} {}", "🦀".repeat(100), "x".repeat(50));
    let local = add(h.session, h.temp.path(), &command);
    local.set_redaction_values(vec![secret.to_string()]);
    local.append_output(b"output-is-not-in-inventory");
    let claimed = add(h.session, h.temp.path(), "already-seen");
    let other = TempDir::new().unwrap();
    let outside = add(h.session, other.path(), "other-workspace");
    let foreign = add(Uuid::new_v4(), h.temp.path(), "other-session");
    for entry in [&local, &claimed, &outside, &foreign] {
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(7),
            signal: None,
            completed_at: entry.started_at() + 567,
        });
    }
    claimed.claim_notice();
    let list = h.output(json!({"shell_id":"list"})).await.unwrap();
    assert_eq!(list.metadata["count"], 1);
    let job = &list.metadata["shells"][0];
    assert_eq!(job["shell_id"], local.id());
    assert_eq!(job["status"], "exited");
    assert_eq!(job["duration_ms"], 567);
    assert_eq!(job["exit_code"], 7);
    assert_eq!(job["pid"], 123);
    assert_eq!(
        job["command_preview"].as_str().unwrap().chars().count(),
        121
    );
    assert!(list.content.contains("***") && list.content.contains("567 ms"));
    assert_eq!(list.content.lines().count(), 2);
    for text in [
        "sensitive-value",
        "other-workspace",
        "other-session",
        "already-seen",
        "output-is-not-in-inventory",
    ] {
        assert!(!list.content.contains(text) && !list.metadata.to_string().contains(text));
    }
    let requests = h.requester.recorded();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].target, format!("bash_output {}", local.id()));
    assert!(!local.notice_claimed() && !outside.notice_claimed() && !foreign.notice_claimed());
    registry.remove_finished(foreign.session_id());
    h.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn batch_kill_stops_only_explicit_jobs_and_claims_their_results_once() {
    let h = ShellHarness::new();
    let (a, pid_a) = h.spawn(&long_running()).await;
    let (b, pid_b) = h.spawn(&long_running()).await;
    let (other, _) = h.spawn(&long_running()).await;
    let list = h.output(json!({"shell_id":"list"})).await.unwrap();
    assert_eq!(list.metadata["count"], 3);
    assert_eq!(list.metadata["shells"][0]["status"], "running");
    let before = h.requester.recorded().len();
    let result = BashKillTool::new()
        .execute(
            json!({"shell_id":a, "additional_shell_ids":[b,a,b]}),
            &h.ctx(),
        )
        .await
        .unwrap();
    let requests = h.requester.recorded();
    assert_eq!(requests.len(), before + 2);
    assert_eq!(requests[before].target, format!("bash_kill {a}"));
    assert_eq!(requests[before + 1].target, format!("bash_kill {b}"));
    assert_eq!(result.metadata["count"], 2);
    for (index, id) in [&a, &b].into_iter().enumerate() {
        let row = &result.metadata["shells"][index];
        assert_eq!(row["shell_id"], *id);
        assert_eq!(row["status"], "killed");
        assert_eq!(row["kill_requested"], true);
        assert!(result.content.contains(id));
    }
    assert_process_dead(pid_a.unwrap()).await;
    assert_process_dead(pid_b.unwrap()).await;
    let remaining = h.output(json!({"shell_id":"list"})).await.unwrap();
    assert_eq!(remaining.metadata["count"], 1);
    assert_eq!(remaining.metadata["shells"][0]["shell_id"], other);
    assert_eq!(remaining.metadata["shells"][0]["status"], "running");
    let repeated = BashKillTool::new()
        .execute(json!({"shell_id":a, "additional_shell_ids":[b]}), &h.ctx())
        .await
        .unwrap();
    assert_eq!(repeated.metadata["shells"][0]["kill_requested"], false);
    assert!(BackgroundShells::global()
        .take_pending_notices(h.session)
        .is_empty());
    h.cleanup().await;
}

struct DenySelectedShell(String);

#[async_trait]
impl PermissionRequester for DenySelectedShell {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        assert_eq!(request.action, PermissionAction::Shell);
        Ok(if request.target.ends_with(&self.0) {
            PermissionDecision::Deny
        } else {
            PermissionDecision::Allow
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn batch_kill_preflights_access_and_scope_for_every_job_before_signalling() {
    let h = ShellHarness::new();
    let (a, _) = h.spawn(&long_running()).await;
    let (b, _) = h.spawn(&long_running()).await;
    let mut ctx = h.ctx();
    ctx.permission_requester = Arc::new(DenySelectedShell(b.clone()));
    let args = json!({"shell_id":a,"additional_shell_ids":[b]});
    assert!(matches!(
        BashOutputTool::new()
            .execute(json!({"shell_id":"list"}), &ctx)
            .await,
        Err(ToolError::PermissionDenied { .. })
    ));
    assert!(matches!(
        BashKillTool::new().execute(args.clone(), &ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    let foreign = ShellHarness::new();
    let (foreign_id, _) = foreign.spawn(&long_running()).await;
    assert!(matches!(
        BashKillTool::new()
            .execute(
                json!({"shell_id":a,"additional_shell_ids":[foreign_id]}),
                &h.ctx()
            )
            .await,
        Err(ToolError::NotFound(_))
    ));
    let cancelled = h.ctx();
    cancelled.cancel.cancel();
    assert!(matches!(
        BashKillTool::new().execute(args, &cancelled).await,
        Err(ToolError::Cancelled)
    ));
    let registry = BackgroundShells::global();
    for (owner, id) in [(&h, a), (&h, b), (&foreign, foreign_id)] {
        let entry = registry
            .find(owner.session, owner.temp.path(), &id)
            .unwrap();
        assert!(entry.kill_reason().is_none() && entry.status().is_running());
        assert!(!entry.notice_claimed());
    }
    h.cleanup().await;
    foreign.cleanup().await;
}

#[tokio::test]
async fn inventory_and_batch_kill_validate_inputs_and_modes_before_permissions() {
    let h = ShellHarness::new();
    for args in [
        json!({"shell_id":"sh_00000000","additional_shell_ids":["any"]}),
        json!({"shell_id":"sh_00000000","additional_shell_ids":vec!["sh_00000001";32]}),
        json!({"shell_id":"sh_00000000","additional_shell_ids":"sh_00000001"}),
        json!({"shell_id":"sh_00000000","shell_ids":["sh_00000001"]}),
    ] {
        assert!(matches!(
            BashKillTool::new().execute(args, &h.ctx()).await,
            Err(ToolError::InvalidInput(_) | ToolError::InvalidArguments(_))
        ));
    }
    assert!(matches!(
        h.output(json!({"shell_id":"list","wait_ms":1000})).await,
        Err(ToolError::InvalidInput(_))
    ));
    for mode in [AgentMode::Plan, AgentMode::Explore] {
        let mut ctx = h.ctx();
        ctx.agent_mode = mode;
        assert!(matches!(
            BashOutputTool::new()
                .execute(json!({"shell_id":"list"}), &ctx)
                .await,
            Err(ToolError::Unsupported(_))
        ));
        assert!(matches!(
            BashKillTool::new()
                .execute(
                    json!({"shell_id":"sh_00000000","additional_shell_ids":["sh_00000001"]}),
                    &ctx
                )
                .await,
            Err(ToolError::Unsupported(_))
        ));
    }
    assert!(h.requester.recorded().is_empty());
}

#[tokio::test]
async fn background_command_secret_is_redacted_before_clipping_or_notice_delivery() {
    use opencode_tools::env_secrets::StaticEnvSecrets;

    let h = ShellHarness::new();
    let secret = "sensitive-command-at-preview-boundary";
    let provider = StaticEnvSecrets::from_pairs([("DEMO_COMMAND_SECRET", secret)]);
    let tool = BashTool::new().with_env_secrets(Arc::new(provider));
    let command = format!("echo {}{secret}", "x".repeat(180));
    let result = tool
        .execute(json!({"command":command,"background":true}), &h.ctx())
        .await
        .unwrap();
    let id = result.metadata["shell_id"].as_str().unwrap();
    let registry = BackgroundShells::global();
    let entry = registry.find(h.session, h.temp.path(), id).unwrap();
    tokio::time::timeout(Duration::from_secs(5), entry.wait_for_completion())
        .await
        .unwrap();
    assert!(!entry.command().contains("sensitive"));
    let tail = h.output(json!({"shell_id":id})).await.unwrap();
    let notices = registry.take_pending_notices(h.session);
    assert_eq!(notices.len(), 1);
    for value in [
        result.content,
        result.metadata.to_string(),
        tail.content,
        tail.metadata.to_string(),
        notices[0].render(),
    ] {
        assert!(!value.contains("sensitive"));
        assert!(value.contains("***"));
    }
    h.cleanup().await;
}

async fn await_logged_shell(
    h: &ShellHarness,
    result: &opencode_core::ToolOutput,
) -> Arc<opencode_core::background_shells::ShellEntry> {
    let id = result.metadata["shell_id"].as_str().unwrap();
    let entry = BackgroundShells::global()
        .find(h.session, h.temp.path(), id)
        .unwrap();
    let completion = tokio::time::timeout(Duration::from_secs(10), entry.wait_for_completion())
        .await
        .unwrap();
    assert_eq!(completion.exit_code, Some(0));
    entry
}

#[tokio::test]
async fn log_pages_recover_evicted_head_and_preserve_completion_notice() {
    let h = ShellHarness::new();
    let logs = h.temp.path().join("logs");
    let result = spawn_with_logs(&h, &logs, &big_output_command())
        .await
        .unwrap();
    let entry = await_logged_shell(&h, &result).await;
    let id = entry.id();
    let tail = h.output(json!({"shell_id":id})).await.unwrap();
    assert!(tail.truncated && !tail.content.contains("line-0000-abcdefghij"));
    assert!(tail.content.contains("offset=1"));
    let page = h
        .output(json!({"shell_id":id,"offset":1,"limit":500}))
        .await
        .unwrap();
    assert!(page.content.starts_with("line-0000-abcdefghij"));
    assert!(page.content.len() <= 32768);
    assert_eq!(page.content.lines().count(), 200);
    assert_eq!(page.metadata["next_offset"], 200);
    assert_eq!(page.metadata["next_column"], 1);
    let final_page = h
        .output(json!({"shell_id":id,"offset":4999,"limit":2}))
        .await
        .unwrap();
    assert!(final_page.content.ends_with("line-4999-abcdefghij\n"));
    assert!(!final_page.truncated && final_page.metadata["next_offset"].is_null());
    let beyond = h
        .output(json!({"shell_id":id,"offset":5001}))
        .await
        .unwrap();
    assert!(beyond.content.contains("End of retained"));
    assert!(!entry.notice_claimed());
    let path = entry.log_path().unwrap().to_owned();
    h.cleanup().await;
    assert!(!path.exists());
    assert!(entry.read_retained_log().unwrap().is_none());
    assert!(matches!(
        h.output(json!({"shell_id":id,"offset":1})).await,
        Err(ToolError::NotFound(_))
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn log_pages_reassemble_unicode_and_redact_plain_text_before_column_slicing() {
    use opencode_tools::env_secrets::StaticEnvSecrets;

    let h = ShellHarness::new();
    let logs = h.temp.path().join("logs");
    let provider = StaticEnvSecrets::from_pairs([("TEST_SECRET", "secret-key-redacted")]);
    let tool = BashTool::with_log_root(logs).with_env_secrets(Arc::new(provider));
    let command = r#"printf 'secret-\033[31mkey-redacted\033[0m!\r\n'; awk 'BEGIN {for(i=0;i<21000;i++)printf "🦀";print "";print "done"}'"#;
    let result = tool
        .execute(json!({"command":command,"background":true}), &h.ctx())
        .await
        .unwrap();
    let entry = await_logged_shell(&h, &result).await;
    let id = entry.id();
    let secret = h
        .output(json!({"shell_id":id,"offset":1,"column":2,"limit":1}))
        .await
        .unwrap();
    assert_eq!(secret.content.lines().next(), Some("**!"));
    assert!(!secret.content.contains("key-redacted"));
    assert_eq!(secret.metadata["next_offset"], 2);
    let mut column = 1;
    let mut decoded = String::new();
    for _ in 0..4 {
        let page = h
            .output(json!({"shell_id":id,"offset":2,"column":column}))
            .await
            .unwrap();
        assert!(page.content.len() <= 32768 && page.content.lines().count() <= 200);
        decoded.push_str(page.content.lines().next().unwrap());
        if !page.truncated {
            assert!(page.content.ends_with("done\n"));
            break;
        }
        assert_eq!(page.metadata["next_offset"], 2);
        let next = page.metadata["next_column"].as_u64().unwrap();
        assert!(next > column);
        column = next;
    }
    assert_eq!(decoded, "🦀".repeat(21000));
    assert!(!entry.notice_claimed());
    h.cleanup().await;
}

#[tokio::test]
async fn log_pages_never_open_replacements_and_reject_changes_to_the_original_bytes() {
    let h = ShellHarness::new();
    let logs = h.temp.path().join("logs");
    let result = spawn_with_logs(&h, &logs, "echo original").await.unwrap();
    let entry = await_logged_shell(&h, &result).await;
    let path = entry.log_path().unwrap();
    let original = h.temp.path().join("saved-log");
    std::fs::rename(path, &original).unwrap();
    std::fs::write(path, b"replacement data").unwrap();
    let args = json!({"shell_id":entry.id(),"offset":1});
    assert_eq!(h.output(args.clone()).await.unwrap().content, "original\n");
    #[cfg(unix)]
    {
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(outside.path(), b"EXTERNAL").unwrap();
        std::fs::remove_file(path).unwrap();
        std::os::unix::fs::symlink(outside.path(), path).unwrap();
        assert_eq!(h.output(args.clone()).await.unwrap().content, "original\n");
        std::fs::remove_file(path).unwrap();
    }
    std::fs::write(&original, b"tampered\n").unwrap();
    let error = h.output(args).await.unwrap_err();
    assert!(matches!(error, ToolError::InvalidInput(_)));
    assert!(!error.to_string().contains("tampered"));
    assert!(!entry.notice_claimed());
    h.cleanup().await;
}

#[tokio::test]
async fn log_pages_require_valid_arguments_authorized_owner_and_completed_log() {
    let h = ShellHarness::new();
    let tool = BashOutputTool::new();
    let valid = "sh_aabbccdd";
    for args in [
        json!({"shell_id":valid,"path":"filename","offset":1}),
        json!({"shell_id":valid,"offset":0}),
        json!({"shell_id":valid,"offset":1,"column":0}),
        json!({"shell_id":valid,"limit":2}),
        json!({"shell_id":valid,"offset":1,"limit":0}),
        json!({"shell_id":valid,"offset":1,"wait_ms":2}),
        json!({"shell_id":valid,"offset":1,"max_bytes":1024}),
        json!({"shell_id":"list","offset":1}),
    ] {
        assert!(matches!(
            h.output(args).await,
            Err(ToolError::InvalidArguments(_) | ToolError::InvalidInput(_))
        ));
    }
    assert!(h.requester.recorded().is_empty());
    let logs = h.temp.path().join("logs");
    let result = spawn_with_logs(&h, &logs, "echo protected").await.unwrap();
    let entry = await_logged_shell(&h, &result).await;
    let args = json!({"shell_id":entry.id(),"offset":1});
    let deny = Arc::new(StubPermissionRequester::new(PermissionDecision::Deny));
    let mut ctx = h.ctx();
    ctx.permission_requester = deny.clone();
    assert!(matches!(
        tool.execute(args.clone(), &ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    assert_eq!(
        deny.recorded()[0].target,
        format!("bash_output {}", entry.id())
    );
    let mut foreign = h.ctx();
    foreign.session_id = Uuid::new_v4();
    assert!(matches!(
        tool.execute(args.clone(), &foreign).await,
        Err(ToolError::NotFound(_))
    ));
    let mut moved = h.ctx();
    moved.workspace_root.push("other");
    assert!(matches!(
        tool.execute(args, &moved).await,
        Err(ToolError::NotFound(_))
    ));
    let (no_log, _) = h.spawn("echo no-log").await;
    h.wait(json!({"shell_id":no_log})).await.unwrap();
    assert!(matches!(
        h.output(json!({"shell_id":no_log,"offset":1})).await,
        Err(ToolError::NotFound(_))
    ));
    let started = spawn_with_logs(&h, &logs, &long_running()).await.unwrap();
    let running = json!({"shell_id":started.metadata["shell_id"],"offset":1});
    assert!(matches!(
        h.output(running).await,
        Err(ToolError::InvalidInput(_))
    ));
    assert!(!entry.notice_claimed());
    h.cleanup().await;
}

#[tokio::test]
async fn yielding_validates_window_mode_workdir_and_permission_before_launch() {
    let h = ShellHarness::new();
    let tool = BashTool::new();
    assert_eq!(
        tool.definition().parameters["properties"]["yield_ms"]["minimum"],
        1
    );
    for args in [
        json!({"command":"echo bad","yield_ms":0}),
        json!({"command":"echo bad","yield_ms":-1}),
        json!({"command":"echo bad","yield_ms":"1"}),
        json!({"command":"echo bad","yield_ms":120001,"timeout_ms":500000}),
        json!({"command":"echo bad","yield_ms":1,"background":true}),
        json!({"command":"echo bad","yield_ms":2,"timeout_ms":2}),
        json!({"command":"echo bad","yield_ms":3,"timeout_ms":2}),
        json!({"command":"echo bad","yield_ms":1,"timeout_ms":86400001}),
        json!({"command":"echo bad","yield_ms":10,"workdir":".."}),
    ] {
        assert!(tool.execute(args, &h.ctx()).await.is_err());
    }
    let args = json!({"command":"echo test","yield_ms":100});
    let mut ctx = h.ctx();
    ctx.agent_mode = AgentMode::Plan;
    assert!(matches!(
        tool.execute(args.clone(), &ctx).await,
        Err(ToolError::Unsupported(_))
    ));
    assert!(h.requester.recorded().is_empty());
    ctx.agent_mode = AgentMode::Build;
    let denied = Arc::new(StubPermissionRequester::new(PermissionDecision::Deny));
    ctx.permission_requester = denied.clone();
    assert!(matches!(
        tool.execute(args, &ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    assert_eq!(denied.recorded()[0].target, "echo test");
    assert!(BackgroundShells::global().is_empty(h.session));
}

#[cfg(unix)]
#[tokio::test]
async fn yielding_short_command_returns_once_with_redacted_output_and_session_workdir() {
    use opencode_tools::env_secrets::StaticEnvSecrets;
    let h = ShellHarness::new();
    let nested = h.temp.path().join("nested");
    std::fs::create_dir(&nested).unwrap();
    let mut ctx = h.ctx();
    ctx.working_dir = nested.clone();
    let tool = BashTool::with_log_root(h.temp.path().join("logs")).with_env_secrets(Arc::new(
        StaticEnvSecrets::from_pairs([("YIELD_SECRET", "yield-private-key")]),
    ));
    std::env::set_var("TRUONGCODE_YIELD_TEST_API_KEY", "fake-provider-key");
    let result=tool.execute(json!({
        "command":"printf '\\033[31mtest\\033[0m %s %s\\n' \"$YIELD_SECRET\" \"${TRUONGCODE_YIELD_TEST_API_KEY:-scrubbed}\"; echo ran > status; exit 7",
        "yield_ms":5000,
    }),&ctx).await;
    std::env::remove_var("TRUONGCODE_YIELD_TEST_API_KEY");
    let result = result.unwrap();
    assert_eq!(result.metadata["yielded"], false);
    assert_eq!(result.metadata["background"], false);
    assert_eq!(result.metadata["timeout_ms"], 120_000);
    assert!(result.metadata["workdir"]
        .as_str()
        .unwrap()
        .ends_with("/nested"));
    assert_eq!(result.metadata["exit_code"], 7);
    assert!(
        output_body(&result.content).contains("test *** scrubbed"),
        "{}",
        result.content
    );
    assert!(!result.content.contains("yield-private-key"));
    assert!(!result.content.contains("fake-provider-key"));
    assert_eq!(
        std::fs::read_to_string(nested.join("status")).unwrap(),
        "ran\n"
    );
    let permissions = h.requester.recorded();
    assert_eq!(permissions.len(), 1);
    assert!(permissions[0].target.ends_with("/nested]"));
    let log = std::fs::read_to_string(result.metadata["log_path"].as_str().unwrap()).unwrap();
    assert!(log.contains("*** scrubbed"));
    assert!(!log.contains("yield-private-key"));
    assert!(BackgroundShells::global()
        .take_pending_notices(h.session)
        .is_empty());
    h.cleanup().await;
}

#[cfg(unix)]
#[tokio::test]
async fn yielding_long_command_hands_off_same_process_and_retains_exactly_one_completion() {
    let h = ShellHarness::new();
    let result=BashTool::new().execute(json!({
        "command":"echo started >> launches; while [ ! -e release ]; do sleep 0.05; done; echo finished-$$",
        "yield_ms":10
    }),&h.ctx()).await.unwrap();
    assert_eq!(result.metadata["yielded"], true);
    assert_eq!(result.metadata["timeout_ms"], 120000);
    let id = result.metadata["shell_id"].as_str().unwrap();
    assert!(is_hex_shell_id(id));
    let registry = BackgroundShells::global();
    let entry = registry.find(h.session, h.temp.path(), id).unwrap();
    let deadline = entry.deadline().unwrap();
    assert!(deadline <= tokio::time::Instant::now() + Duration::from_secs(120));
    entry.set_deadline(deadline + Duration::from_secs(60));
    assert_eq!(entry.deadline(), Some(deadline));
    let pid = entry.pid().unwrap();
    assert_eq!(result.metadata["pid"], pid);
    assert!(entry.status().is_running());
    assert!(!entry.notice_claimed());
    h.cancel.cancel();
    std::fs::write(h.temp.path().join("release"), "").unwrap();
    let done = tokio::time::timeout(Duration::from_secs(5), entry.wait_for_completion())
        .await
        .unwrap();
    assert_eq!(done.exit_code, Some(0));
    assert_eq!(
        std::fs::read_to_string(h.temp.path().join("launches")).unwrap(),
        "started\n"
    );
    let notices = registry.take_pending_notices(h.session);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].shell_id, id);
    assert!(notices[0].output_tail.contains(&format!("finished-{pid}")));
    assert!(registry.take_pending_notices(h.session).is_empty());
    assert_process_dead(pid).await;
    h.cleanup().await;
}

#[cfg(unix)]
#[tokio::test]
async fn yielding_preserves_the_hard_deadline_and_inline_wait_suppresses_notice() {
    let h = ShellHarness::new();
    let result = BashTool::new()
        .execute(
            json!({
                "command":"echo beginning; sleep 30",
                "yield_ms":10,
                "timeout_ms":700
            }),
            &h.ctx(),
        )
        .await
        .unwrap();
    assert_eq!(result.metadata["yielded"], true);
    assert_eq!(result.metadata["timeout_ms"], 700);
    let id = result.metadata["shell_id"].as_str().unwrap();
    let final_result = h
        .wait(json!({"shell_id":id,"timeout_ms":5000}))
        .await
        .unwrap();
    assert_eq!(final_result.metadata["status"], "timed_out");
    assert!(output_body(&final_result.content).contains("beginning"));
    assert_eq!(
        BackgroundShells::global().pending_notice_count(h.session),
        0
    );
    assert_process_dead(result.metadata["pid"].as_u64().unwrap() as u32).await;
    h.cleanup().await;
}

#[cfg(unix)]
#[tokio::test]
async fn dropping_or_cancelling_before_yield_reaps_the_process_group_without_notifications() {
    for drop_tool in [false, true] {
        let h = ShellHarness::new();
        let ctx = h.ctx();
        let task = tokio::spawn(async move {
            BashTool::new()
                .execute(
                    json!({
                        "command":"sleep 30 & echo child=$!; wait",
                        "yield_ms":15000,
                    }),
                    &ctx,
                )
                .await
        });
        let registry = BackgroundShells::global();
        let entry = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(entry) = registry.list(h.session).into_iter().next() {
                    if entry.total_output_bytes() > 0 {
                        break entry;
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let child_pid = String::from_utf8(entry.output(128).bytes)
            .unwrap()
            .trim()
            .strip_prefix("child=")
            .unwrap()
            .parse::<u32>()
            .unwrap();
        if drop_tool {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        } else {
            h.cancel.cancel();
            assert!(matches!(task.await.unwrap(), Err(ToolError::Cancelled)));
        }
        let done = tokio::time::timeout(Duration::from_secs(5), entry.wait_for_completion())
            .await
            .unwrap();
        assert_eq!(done.status, ShellStatus::Killed);
        assert!(entry.notice_claimed());
        assert_process_dead(entry.pid().unwrap()).await;
        assert_process_dead(child_pid).await;
        assert!(registry.take_pending_notices(h.session).is_empty());
        h.cleanup().await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn yielding_verbose_short_command_bounds_output_and_preserves_the_final_lines() {
    use opencode_core::background_shells::BACKGROUND_OUTPUT_CAPACITY;
    let h = ShellHarness::new();
    let result = BashTool::new()
        .execute(
            json!({"command":&big_output_command(),"yield_ms":10000}),
            &h.ctx(),
        )
        .await
        .unwrap();
    assert!(result.truncated);
    assert_eq!(
        result.metadata["returned_output_bytes"],
        BACKGROUND_OUTPUT_CAPACITY
    );
    assert_eq!(result.metadata["yielded"], false);
    let text = output_body(&result.content);
    assert!(text.ends_with("line-4999-abcdefghij\n"));
    assert!(!text.contains("line-0000-abcdefghij"));
    assert!(text.len() <= BACKGROUND_OUTPUT_CAPACITY + 1);
    assert!(BackgroundShells::global()
        .take_pending_notices(h.session)
        .is_empty());
    h.cleanup().await;
}

/// Exercise the actual environment entry point in a separate test process so
/// other concurrently running shell tests keep their own interpreter.
#[tokio::test]
async fn trusted_shell_is_shared_by_foreground_background_and_yield() {
    const MARKER: &str = "TRUONGCODE_TEST_SHELL_PREFERENCE";
    #[cfg(unix)]
    let (name, syntax, command) = (
        "bash",
        "/bin/bash",
        r#"vals=(alpha beta); [[ ${vals[1]} == beta ]] || exit 1; echo "$OPENCODE_SESSION_ID"; printf 'shell-%d\n' "$((7123 + 17))"; exit 7"#,
    );
    #[cfg(windows)]
    let (name, syntax, command) = (
        "powershell",
        "Windows PowerShell",
        r#"Write-Output $env:OPENCODE_SESSION_ID; Write-Output ("shell-" + (7123 + 17)); exit 7"#,
    );
    if std::env::var_os(MARKER).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "trusted_shell_is_shared_by_foreground_background_and_yield",
                "--nocapture",
            ])
            .env(MARKER, "1")
            .env("TRUONGCODE_SHELL", name)
            .env("OPENCODE_SESSION_ID", "stale-parent-session")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        return;
    }

    let h = ShellHarness::new();
    let tool = BashTool::with_log_root(h.temp.path().join("logs"));
    let definition = tool.definition();
    let schema = &definition.parameters["properties"];
    assert!(schema["command"]["description"]
        .as_str()
        .unwrap()
        .contains(syntax));
    assert!(schema.get("shell").is_none());

    // An invalid value fails before permission or launch. It cannot affect
    // the tool that was constructed above and advertised to the model.
    std::env::set_var("TRUONGCODE_SHELL", "./workspace-shell");
    let rejected = BashTool::new()
        .execute(json!({"command":command}), &h.ctx())
        .await
        .unwrap_err();
    assert!(matches!(rejected, ToolError::InvalidInput(_)));
    assert!(h.requester.recorded().is_empty());

    let foreground = tool
        .execute(json!({"command":command}), &h.ctx())
        .await
        .unwrap();
    assert!(foreground.content.contains("shell-7140"), "{foreground:?}");
    assert!(foreground.content.contains(&h.session.to_string()));
    assert!(
        foreground.content.contains("Exit code: 7"),
        "{foreground:?}"
    );

    let yielded = tool
        .execute(json!({"command":command, "yield_ms":10000}), &h.ctx())
        .await
        .unwrap();
    assert_eq!(yielded.metadata["yielded"], false);
    assert_eq!(yielded.metadata["exit_code"], 7);
    assert!(output_body(&yielded.content).contains(&h.session.to_string()));
    assert!(
        output_body(&yielded.content).contains("shell-7140"),
        "{yielded:?}"
    );

    let background = tool
        .execute(json!({"command":command, "background":true}), &h.ctx())
        .await
        .unwrap();
    assert_eq!(background.metadata["command"], command);
    let requests = h.requester.recorded();
    assert_eq!(requests.len(), 3);
    assert!(requests
        .iter()
        .all(|r| r.action == PermissionAction::Shell && r.target == command));
    let waited = h
        .wait(json!({"shell_id":background.metadata["shell_id"], "timeout_ms":10000}))
        .await
        .unwrap();
    assert_eq!(waited.metadata["exit_code"], 7);
    assert!(output_body(&waited.content).contains(&h.session.to_string()));
    assert!(
        output_body(&waited.content).contains("shell-7140"),
        "{waited:?}"
    );
    // Reading the finished job has its own approval, separate from
    // the three executions of the command.
    let recorded = h.requester.recorded();
    assert_eq!(recorded.len(), 4);
    assert_eq!(recorded[3].action, PermissionAction::Shell);
    assert_eq!(
        recorded[3].target,
        format!(
            "bash_wait {}",
            background.metadata["shell_id"].as_str().unwrap()
        )
    );
    h.cleanup().await;
}

mod handoff {
    use super::*;
    use opencode_core::background_shells::{ShellCompletion, ShellEntry, MAX_SHELLS_PER_SESSION};
    use opencode_core::{AgentEvent, ToolOutput};
    use opencode_tools::bash::with_foreground_launch;
    use opencode_tools::env_secrets::StaticEnvSecrets;
    use opencode_tools::handoff::ForegroundShells;
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    const GRACE: Duration = Duration::from_secs(8);

    fn gated() -> String {
        script(
            "echo started >> launches; echo early-$$; printf 'private-'; echo > ready; \
             while [ ! -e release ]; do sleep 0.02; done; printf 'handoff-secret\\nlate\\n'; exit 7",
            "handoff",
        )
    }

    async fn ready(h: &ShellHarness) {
        timeout(GRACE, async {
            while !h.temp.path().join("ready").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("shell never reached its release gate");
    }

    async fn start(
        host: &ForegroundShells,
        ctx: &ToolContext,
        tool: BashTool,
        args: Value,
    ) -> JoinHandle<Result<ToolOutput, ToolError>> {
        let mut events = ctx.events.subscribe();
        let context = ctx.clone();
        let tool = tool.with_handoffs(host.clone());
        let task = tokio::spawn(async move { tool.execute(args, &context).await });
        let event = timeout(GRACE, events.recv()).await.unwrap().unwrap();
        assert!(matches!(
            event,
            AgentEvent::ToolCallProgress { session_id, call_id, delta }
            if session_id == ctx.session_id && call_id == ctx.call_id
                && delta == "Running in foreground"
        ));
        assert!(host.is_running(ctx.session_id, ctx.message_id, &ctx.call_id));
        task
    }

    async fn transfer(host: &ForegroundShells, ctx: &ToolContext) -> usize {
        timeout(
            GRACE,
            host.handoff(
                ctx.session_id,
                ctx.message_id,
                &[ctx.call_id.clone(), ctx.call_id.clone()],
            ),
        )
        .await
        .expect("handoff must respond before the gated process exits")
    }

    #[derive(Default)]
    struct ApprovalGate {
        requested: CancellationToken,
        allowed: CancellationToken,
    }

    #[async_trait]
    impl PermissionRequester for ApprovalGate {
        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            assert_eq!(request.action, PermissionAction::Shell);
            self.requested.cancel();
            self.allowed.cancelled().await;
            Ok(PermissionDecision::Allow)
        }
    }

    #[tokio::test]
    async fn no_approval_or_dropped_request_can_be_replayed_into_a_reused_call_id() {
        let h = ShellHarness::new();
        let mut ctx = h.ctx();
        let gate = Arc::new(ApprovalGate::default());
        ctx.permission_requester = gate.clone();
        let host = ForegroundShells::default();
        let tool = BashTool::new().with_handoffs(host.clone());
        let mut events = ctx.events.subscribe();
        let mut first = tool.execute(json!({"command": long_running()}), &ctx);
        tokio::select! {
            result = &mut first => panic!("ran without approval: {result:?}"),
            _ = gate.requested.cancelled() => {}
        }
        assert!(events.try_recv().is_err());
        assert_eq!(transfer(&host, &ctx).await, 0);
        gate.allowed.cancel();
        tokio::select! {
            result = &mut first => panic!("early completion: {result:?}"),
            _ = events.recv() => {}
        }
        assert!(host.is_running(ctx.session_id, ctx.message_id, &ctx.call_id));
        let ids = [ctx.call_id.clone()];
        let mut requested = Box::pin(host.handoff(ctx.session_id, ctx.message_id, &ids));
        // Poll the request once without polling the tool, then simulate
        // the runner dropping the tool future on Stop.
        tokio::select! {
            biased;
            moved = &mut requested => panic!("acknowledged before adoption: {moved}"),
            _ = std::future::ready(()) => {}
        }
        drop(first);
        assert!(!host.is_running(ctx.session_id, ctx.message_id, &ctx.call_id));
        // Even this identical key must have an entirely independent receiver.
        let second = start(
            &host,
            &ctx,
            BashTool::new(),
            json!({"command": long_running()}),
        )
        .await;
        assert_eq!(timeout(GRACE, requested).await.unwrap(), 0);
        assert!(host.is_running(ctx.session_id, ctx.message_id, &ctx.call_id));
        ctx.cancel.cancel();
        assert!(!host.is_running(ctx.session_id, ctx.message_id, &ctx.call_id));
        assert_eq!(transfer(&host, &ctx).await, 0);
        assert!(matches!(second.await.unwrap(), Err(ToolError::Cancelled)));
        assert!(BackgroundShells::global().is_empty(h.session));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exited_leader_is_ineligible_even_before_the_tool_collects_its_result() {
        let h = ShellHarness::new();
        let ctx = h.ctx();
        let host = ForegroundShells::default();
        let tool = BashTool::new().with_handoffs(host.clone());
        let mut events = ctx.events.subscribe();
        let mut executing = tool.execute(json!({"command": gated()}), &ctx);
        tokio::select! {
            result = &mut executing => panic!("early completion: {result:?}"),
            _ = events.recv() => {}
        }
        ready(&h).await;
        std::fs::write(h.temp.path().join("release"), "").unwrap();
        timeout(GRACE, async {
            while host.is_running(ctx.session_id, ctx.message_id, &ctx.call_id) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(transfer(&host, &ctx).await, 0);
        let result = executing.await.unwrap();
        assert_eq!(result.metadata["exit_code"], 7);
        assert!(BackgroundShells::global().is_empty(h.session));
    }

    #[tokio::test]
    async fn batch_snapshot_moves_only_the_requested_live_jobs_once() {
        let h = ShellHarness::new();
        let mut first = h.ctx();
        first.call_id = "z-last".into();
        let mut second = first.clone();
        second.call_id = "second-call".into();
        let host = ForegroundShells::default();
        assert!(host.running(h.session).is_empty());
        let task_a = start(
            &host,
            &first,
            BashTool::new(),
            json!({"command": long_running()}),
        )
        .await;
        let task_b = start(
            &host,
            &second,
            BashTool::new(),
            json!({"command": long_running(), "yield_ms": 15000}),
        )
        .await;
        assert!(host.running(Uuid::new_v4()).is_empty());
        assert_eq!(
            host.running(h.session),
            vec![
                (second.message_id, second.call_id.clone()),
                (first.message_id, first.call_id.clone()),
            ]
        );
        let ids = [
            first.call_id.clone(),
            second.call_id.clone(),
            "queued".into(),
            first.call_id.clone(),
        ];
        assert_eq!(
            timeout(
                GRACE,
                host.handoff(first.session_id, first.message_id, &ids)
            )
            .await
            .unwrap(),
            2
        );
        let a = task_a.await.unwrap().unwrap();
        let b = task_b.await.unwrap().unwrap();
        assert_ne!(a.metadata["shell_id"], b.metadata["shell_id"]);
        assert_eq!(BackgroundShells::global().len(h.session), 2);
        assert_eq!(
            host.handoff(first.session_id, first.message_id, &ids).await,
            0
        );
        assert!(host.running(h.session).is_empty());
        h.cleanup().await;
        assert_process_dead(a.metadata["pid"].as_u64().unwrap() as u32).await;
        assert_process_dead(b.metadata["pid"].as_u64().unwrap() as u32).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn output_activity_is_scoped_to_one_launch_even_after_a_reused_call_id() {
        let h = ShellHarness::new();
        let ctx = h.ctx();
        let host = ForegroundShells::default();
        let root = h.temp.path();
        let watch = |host: &ForegroundShells, ctx: &ToolContext| {
            host.output_activity(
                ctx.session_id,
                ctx.message_id,
                &ctx.call_id,
                &ctx.workspace_root,
            )
        };
        assert!(watch(&host, &ctx).is_none());
        let mut previous: Option<opencode_tools::handoff::ForegroundOutput> = None;
        for phase in ["finish", "handoff", "cancel"] {
            let task = start(&host, &ctx, BashTool::new(), json!({"command": gated()})).await;
            let current = watch(&host, &ctx).unwrap();
            ready(&h).await;
            timeout(GRACE, async {
                while current.kibibytes(root).is_none() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the foreground launch must produce an output indication");
            assert_eq!(current.kibibytes(root), Some(0));
            assert!(current.kibibytes(&root.join("other")).is_none());
            assert!(watch(&ForegroundShells::default(), &ctx).is_none());
            for field in 0..4 {
                let mut other = ctx.clone();
                match field {
                    0 => other.session_id = Uuid::new_v4(),
                    1 => other.message_id = Uuid::new_v4(),
                    2 => other.call_id.push('x'),
                    _ => other.workspace_root = root.join("other"),
                }
                assert!(watch(&host, &other).is_none());
            }
            if let Some(old) = &previous {
                assert!(old != &current && old.kibibytes(root).is_none());
            }
            if phase == "handoff" {
                assert_eq!(transfer(&host, &ctx).await, 1);
                assert!(current.kibibytes(root).is_none());
            } else if phase == "cancel" {
                h.cancel.cancel();
                assert!(current.kibibytes(root).is_none());
            }
            if phase != "cancel" {
                std::fs::write(root.join("release"), []).unwrap();
            }
            let result = timeout(GRACE, task).await.unwrap().unwrap();
            assert!(watch(&host, &ctx).is_none());
            assert!(current.kibibytes(root).is_none());
            if phase == "cancel" {
                assert!(matches!(result, Err(ToolError::Cancelled)));
            } else {
                let output = result.unwrap();
                if phase == "handoff" {
                    let id = output.metadata["shell_id"].as_str().unwrap();
                    let entry = BackgroundShells::global()
                        .find(h.session, root, id)
                        .unwrap();
                    let done = timeout(GRACE, entry.wait_for_completion()).await.unwrap();
                    assert_eq!(done.exit_code, Some(7));
                } else {
                    assert!(output.content.contains("late"));
                }
                std::fs::remove_file(root.join("release")).unwrap();
                std::fs::remove_file(root.join("ready")).unwrap();
            }
            previous = Some(current);
        }
        assert_eq!(h.requester.recorded().len(), 3);
        h.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_live_launch_scoped_to_runtime_message_session_and_call() {
        let h = ShellHarness::new();
        let ctx = h.ctx();
        let host = ForegroundShells::default();
        let registry = BackgroundShells::global();
        let logs = h.temp.path().join("logs");
        let secret = "private-handoff-secret";
        let tool = BashTool::with_log_root(&logs).with_env_secrets(Arc::new(
            StaticEnvSecrets::from_pairs([("HANDOFF_SECRET", secret)]),
        ));
        assert_eq!(transfer(&host, &ctx).await, 0);
        let task = start(&host, &ctx, tool, json!({"command": gated()})).await;
        ready(&h).await;
        assert!(!logs.exists());
        assert!(registry.is_empty(h.session));
        assert_eq!(transfer(&ForegroundShells::default(), &ctx).await, 0);
        for index in 0..3 {
            let mut stale = ctx.clone();
            match index {
                0 => stale.session_id = Uuid::new_v4(),
                1 => stale.message_id = Uuid::new_v4(),
                _ => stale.call_id = "other-call".into(),
            }
            assert!(!host.is_running(stale.session_id, stale.message_id, &stale.call_id));
            assert_eq!(transfer(&host, &stale).await, 0);
        }
        assert!(registry.is_empty(h.session));
        let (first, second) = tokio::join!(transfer(&host, &ctx), transfer(&host, &ctx));
        assert_eq!(first + second, 1);
        assert!(!host.is_running(ctx.session_id, ctx.message_id, &ctx.call_id));
        assert_eq!(transfer(&host, &ctx).await, 0);
        assert_eq!(h.requester.recorded().len(), 1);
        let result = timeout(GRACE, task).await.unwrap().unwrap().unwrap();
        assert_eq!(result.metadata["handed_off"], true);
        assert_eq!(result.metadata["background"], true);
        assert!(result.metadata["timeout_ms"].is_null());
        let id = result.metadata["shell_id"].as_str().unwrap();
        assert!(result.content.contains(id));
        assert!(result.content.contains("Do not start another copy"));
        assert_eq!(registry.len(h.session), 1);
        let entry = registry.find(h.session, h.temp.path(), id).unwrap();
        assert!(entry.deadline().is_none());
        let pid = entry.pid().unwrap();
        assert_eq!(result.metadata["pid"], pid);
        assert!(process_alive(pid));
        wait_for_output(&h, id, "early").await;
        // The tool's old owner can stop now without killing the shell.
        h.cancel.cancel();
        std::fs::write(h.temp.path().join("release"), "").unwrap();
        let done = timeout(GRACE, entry.wait_for_completion()).await.unwrap();
        assert_eq!(done.status, ShellStatus::Exited);
        assert_eq!(done.exit_code, Some(7));
        assert_process_dead(pid).await;
        assert_eq!(
            std::fs::read_to_string(h.temp.path().join("launches")).unwrap(),
            "started\n"
        );
        let notices = registry.take_pending_notices(h.session);
        assert_eq!(notices.len(), 1);
        assert!(registry.take_pending_notices(h.session).is_empty());
        let log = std::fs::read_to_string(entry.log_path().unwrap()).unwrap();
        for text in [&notices[0].output_tail, &log] {
            assert_eq!(text.matches("early").count(), 1, "{text}");
            #[cfg(unix)]
            assert!(text.contains(&format!("early-{pid}")), "{text}");
            assert_eq!(text.matches("late").count(), 1, "{text}");
            assert!(text.contains("***"), "{text}");
            assert!(!text.contains(secret), "{text}");
        }
        h.cleanup().await;
        assert!(!entry.log_path().unwrap().exists());
    }

    #[tokio::test]
    async fn explicit_deadline_still_kills_a_transferred_shell() {
        let h = ShellHarness::new();
        let ctx = h.ctx();
        let host = ForegroundShells::default();
        let task = start(
            &host,
            &ctx,
            BashTool::new(),
            json!({"command": long_running(), "timeout_ms": 1000}),
        )
        .await;
        assert_eq!(transfer(&host, &ctx).await, 1);
        let result = task.await.unwrap().unwrap();
        assert_eq!(result.metadata["timeout_ms"], 1000);
        let entry = BackgroundShells::global()
            .find(
                h.session,
                h.temp.path(),
                result.metadata["shell_id"].as_str().unwrap(),
            )
            .unwrap();
        assert!(entry.deadline().unwrap() <= tokio::time::Instant::now() + Duration::from_secs(1));
        let done = h
            .wait(json!({"shell_id": result.metadata["shell_id"], "timeout_ms": 6000}))
            .await
            .unwrap();
        assert_eq!(done.metadata["status"], "timed_out");
        assert_process_dead(result.metadata["pid"].as_u64().unwrap() as u32).await;
        assert!(BackgroundShells::global()
            .take_pending_notices(h.session)
            .is_empty());
        h.cleanup().await;
    }

    #[tokio::test]
    async fn early_handoff_of_a_yield_wait_keeps_the_one_registered_job() {
        let h = ShellHarness::new();
        let ctx = h.ctx();
        let host = ForegroundShells::default();
        let task = start(
            &host,
            &ctx,
            BashTool::new(),
            json!({"command":long_running(), "timeout_ms": 30000, "yield_ms": 15000}),
        )
        .await;
        let registry = BackgroundShells::global();
        let original = registry.list(h.session).pop().unwrap();
        assert_eq!(transfer(&host, &ctx).await, 1);
        let result = task.await.unwrap().unwrap();
        assert_eq!(result.metadata["yielded"], true);
        assert_eq!(result.metadata["handed_off"], true);
        assert_eq!(result.metadata["timeout_ms"], 30000);
        assert_eq!(result.metadata["shell_id"], original.id());
        assert_eq!(registry.len(h.session), 1);
        assert_eq!(transfer(&host, &ctx).await, 0);
        assert_eq!(
            h.kill(original.id()).await.unwrap().metadata["status"],
            "killed"
        );
        assert_process_dead(original.pid().unwrap()).await;
        h.cleanup().await;
    }

    #[tokio::test]
    async fn workspace_shutdown_reaps_transferred_leader_and_descendant() {
        let h = ShellHarness::new();
        let ctx = h.ctx();
        let host = ForegroundShells::default();
        let command = script("sleep 30 & echo CHILD=$!; wait", "child");
        let task = start(&host, &ctx, BashTool::new(), json!({"command":command})).await;
        assert_eq!(transfer(&host, &ctx).await, 1);
        let result = task.await.unwrap().unwrap();
        let id = result.metadata["shell_id"].as_str().unwrap();
        let (child, _) = wait_for_child_pid(&h, id).await;
        let registry = BackgroundShells::global();
        let entry = registry.find(h.session, h.temp.path(), id).unwrap();
        assert_eq!(registry.shutdown_workspace(h.temp.path(), GRACE).await, 1);
        assert!(registry.is_empty(h.session));
        assert_eq!(entry.status(), ShellStatus::Killed);
        assert_process_dead(entry.pid().unwrap()).await;
        assert_process_dead(child).await;
    }

    #[tokio::test]
    async fn full_registry_keeps_the_command_in_foreground_and_preserves_output() {
        let h = ShellHarness::new();
        let ctx = h.ctx();
        let host = ForegroundShells::default();
        let registry = BackgroundShells::global();
        for _ in 0..MAX_SHELLS_PER_SESSION {
            registry
                .register(Arc::new(ShellEntry::new(
                    h.session,
                    h.temp.path(),
                    "reserved",
                    None,
                )))
                .unwrap();
        }
        let logs = h.temp.path().join("logs");
        let task = start(
            &host,
            &ctx,
            BashTool::with_log_root(&logs),
            json!({"command":gated()}),
        )
        .await;
        ready(&h).await;
        assert_eq!(transfer(&host, &ctx).await, 0);
        assert!(host.is_running(ctx.session_id, ctx.message_id, &ctx.call_id));
        assert!(!logs.exists());
        assert_eq!(registry.len(h.session), MAX_SHELLS_PER_SESSION);
        std::fs::write(h.temp.path().join("release"), "").unwrap();
        let result = timeout(GRACE, task).await.unwrap().unwrap().unwrap();
        assert!(result.content.contains("early"));
        assert!(result.content.contains("late"));
        assert_eq!(result.metadata["exit_code"], 7);
        assert!(result.metadata.get("shell_id").is_none());
        assert!(!host.is_running(ctx.session_id, ctx.message_id, &ctx.call_id));
        assert_eq!(transfer(&host, &ctx).await, 0);
        for entry in registry.list(h.session) {
            entry.finish(ShellCompletion {
                status: ShellStatus::Exited,
                exit_code: Some(0),
                signal: None,
                completed_at: opencode_core::now_millis(),
            });
        }
        h.cleanup().await;
    }

    #[tokio::test]
    async fn interactive_prelaunch_rechecks_after_permission_and_before_spawning() {
        use opencode_tools::bash::with_checked_foreground_launch;
        use std::sync::atomic::{AtomicUsize, Ordering};

        // A quoted command also exercises the Windows piped cmd.exe path.
        for command in ["echo plain > marker", r#"echo "quoted" > marker"#] {
            for valid_checks in 0..=2 {
                let h = ShellHarness::new();
                let ctx = h.ctx();
                let checks = Arc::new(AtomicUsize::new(0));
                let observed = checks.clone();
                let launched = CancellationToken::new();
                let signal = launched.clone();
                let tool = BashTool::new();
                let result = with_checked_foreground_launch(
                    tool.execute(json!({"command":command}), &ctx),
                    move || observed.fetch_add(1, Ordering::SeqCst) < valid_checks,
                    move || signal.cancel(),
                )
                .await;
                assert_eq!(checks.load(Ordering::SeqCst), (valid_checks + 1).min(2));
                assert_eq!(h.temp.path().join("marker").exists(), valid_checks == 2);
                assert_eq!(launched.is_cancelled(), valid_checks == 2);
                if valid_checks == 2 {
                    assert_eq!(result.unwrap().metadata["exit_code"], 0);
                } else {
                    assert!(matches!(result, Err(ToolError::PermissionDenied { .. })));
                }
                h.cleanup().await;
            }
        }
    }

    #[tokio::test]
    async fn manual_shell_and_background_launch_never_offer_handoff() {
        let h = ShellHarness::new();
        let ctx = h.ctx();
        let mut events = ctx.events.subscribe();
        let host = ForegroundShells::default();
        let tool = BashTool::new().with_handoffs(host.clone());
        let started = tool
            .execute(json!({"command":long_running(),"background":true}), &ctx)
            .await
            .unwrap();
        assert_eq!(transfer(&host, &ctx).await, 0);
        h.kill(started.metadata["shell_id"].as_str().unwrap())
            .await
            .unwrap();
        let launched = CancellationToken::new();
        let signal = launched.clone();
        let context = ctx.clone();
        let task = tokio::spawn(async move {
            with_foreground_launch(
                tool.execute(json!({"command":long_running()}), &context),
                move || signal.cancel(),
            )
            .await
        });
        timeout(GRACE, launched.cancelled()).await.unwrap();
        assert!(!host.is_running(ctx.session_id, ctx.message_id, &ctx.call_id));
        assert_eq!(transfer(&host, &ctx).await, 0);
        assert!(events.try_recv().is_err());
        ctx.cancel.cancel();
        assert!(matches!(task.await.unwrap(), Err(ToolError::Cancelled)));
        h.cleanup().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn oversized_prefix_still_retains_the_newest_tail_without_a_misleading_log() {
        use opencode_core::background_shells::BACKGROUND_OUTPUT_CAPACITY;
        let h = ShellHarness::new();
        let ctx = h.ctx();
        let host = ForegroundShells::default();
        let logs = h.temp.path().join("logs");
        let command = "yes X | head -c 3000000; echo newest-before; echo > ready; \
             while [ ! -e release ]; do sleep 0.02; done; echo newest-after";
        let task = start(
            &host,
            &ctx,
            BashTool::with_log_root(&logs),
            json!({"command":command}),
        )
        .await;
        ready(&h).await;
        assert_eq!(transfer(&host, &ctx).await, 1);
        let result = task.await.unwrap().unwrap();
        let id = result.metadata["shell_id"].as_str().unwrap();
        let entry = BackgroundShells::global()
            .find(h.session, h.temp.path(), id)
            .unwrap();
        assert!(entry.log_path().is_none());
        assert!(result.metadata["log_path"].is_null());
        assert!(!logs.exists());
        std::fs::write(h.temp.path().join("release"), "").unwrap();
        let done = h
            .wait(json!({"shell_id":id, "timeout_ms":6000}))
            .await
            .unwrap();
        assert!(entry.total_output_bytes() > 2_000_000);
        assert_eq!(
            entry.output(usize::MAX).retained_bytes,
            BACKGROUND_OUTPUT_CAPACITY
        );
        let output = output_body(&done.content);
        assert!(output.contains("newest-before"), "{output}");
        assert!(output.contains("newest-after"), "{output}");
        h.cleanup().await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn conpty_writer_and_job_survive_the_handoff_until_kill() {
        let h = ShellHarness::new();
        let ctx = h.ctx();
        let host = ForegroundShells::default();
        let task = start(
            &host,
            &ctx,
            BashTool::new(),
            json!({"command":"echo ready & set /p input=waiting"}),
        )
        .await;
        assert_eq!(transfer(&host, &ctx).await, 1);
        let result = task.await.unwrap().unwrap();
        let id = result.metadata["shell_id"].as_str().unwrap();
        wait_for_output(&h, id, "ready").await;
        let pid = result.metadata["pid"].as_u64().unwrap() as u32;
        assert!(process_alive(pid));
        assert_eq!(h.kill(id).await.unwrap().metadata["status"], "killed");
        assert_process_dead(pid).await;
        h.cleanup().await;
    }
}

/// Only the child process has this shell preference. A Windows installation
/// without Git Bash must reject the request, never interpret it as cmd text.
#[cfg(windows)]
#[tokio::test]
async fn windows_git_bash_keeps_quoted_text_session_and_status_across_transports() {
    const MARKER: &str = "TRUONGCODE_TEST_GIT_BASH";
    if std::env::var_os(MARKER).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "windows_git_bash_keeps_quoted_text_session_and_status_across_transports",
                "--nocapture",
            ])
            .env(MARKER, "1")
            .env("TRUONGCODE_SHELL", "git-bash")
            .env("OPENCODE_SESSION_ID", "old-session")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        return;
    }
    let h = ShellHarness::new();
    let tool = BashTool::with_log_root(h.temp.path().join("logs"));
    let description = tool.definition().parameters["properties"]["command"]["description"]
        .as_str()
        .unwrap()
        .to_owned();
    let command = r#"words=("hello world" beta); printf '<%s><%s><%s>\n' "${words[0]}" "${words[1]}" "$OPENCODE_SESSION_ID"; exit 7"#;
    if description.starts_with("Shell unavailable") {
        // Hosted Windows CI includes the machine installation of Git.
        assert!(
            std::env::var_os("GITHUB_ACTIONS").is_none(),
            "{description}"
        );
        let result = tool.execute(json!({"command":command}), &h.ctx()).await;
        assert!(matches!(result, Err(ToolError::InvalidInput(_))));
        assert!(h.requester.recorded().is_empty());
        h.cleanup().await;
        return;
    }
    assert!(description.contains("Git Bash for Windows"));
    let expected = format!("<hello world><beta><{}>", h.session);
    let foreground = tool
        .execute(json!({"command":command}), &h.ctx())
        .await
        .unwrap();
    assert!(foreground.content.contains(&expected), "{foreground:?}");
    assert!(
        foreground.content.contains("Exit code: 7"),
        "{foreground:?}"
    );
    let yielded = tool
        .execute(json!({"command":command,"yield_ms":10000}), &h.ctx())
        .await
        .unwrap();
    assert!(yielded.content.contains(&expected), "{yielded:?}");
    assert_eq!(yielded.metadata["exit_code"], 7);
    let job = tool
        .execute(json!({"command":command,"background":true}), &h.ctx())
        .await
        .unwrap();
    let calls = h.requester.recorded();
    assert_eq!(calls.len(), 3);
    assert!(calls
        .iter()
        .all(|call| call.target == command && call.action == PermissionAction::Shell));
    let reply = h
        .wait(json!({"shell_id":job.metadata["shell_id"],"timeout_ms":10000}))
        .await
        .unwrap();
    assert!(reply.content.contains(&expected), "{reply:?}");
    assert_eq!(reply.metadata["exit_code"], 7);
    // Reading the finished job has its own approval, separate from
    // the three executions of the command.
    let recorded = h.requester.recorded();
    assert_eq!(recorded.len(), 4);
    assert_eq!(recorded[3].action, PermissionAction::Shell);
    assert_eq!(
        recorded[3].target,
        format!("bash_wait {}", job.metadata["shell_id"].as_str().unwrap())
    );
    h.cleanup().await;
}
