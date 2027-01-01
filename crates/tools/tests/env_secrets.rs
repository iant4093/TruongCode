//! T107: real-process integration tests for env-secret injection and
//! redaction in the foreground `bash` and background shell tools, plus the
//! generic `RedactingTool` decorator.
//!
//! Every test uses local shell builtins (`printf`, `printenv`, `cut`, `sleep`)
//! and short-lived processes; no network and no API keys. Secret values are
//! synthetic test strings. Each test owns a fresh session id so the
//! process-global background registry never shares state between tests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use opencode_core::background_shells::BackgroundShells;
use opencode_core::event::EventBus;
use opencode_core::file_tracker::{FileRecord, FileTracker};
use opencode_core::mode::AgentMode;
use opencode_core::permission::{
    PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
use opencode_core::tool::{Tool, ToolContext, ToolError};
use opencode_tools::background::{BashKillTool, BashOutputTool, BashWaitTool};
use opencode_tools::bash::BashTool;
use opencode_tools::env_secrets::{
    EnvSecretProvider, FailingEnvSecrets, RedactingTool, StaticEnvSecrets,
};
use opencode_tools::read::ReadTool;
use serde_json::json;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// ToolContext collaborators
// ---------------------------------------------------------------------------

struct AllowAllPermissions;

#[async_trait]
impl PermissionRequester for AllowAllPermissions {
    async fn request(
        &self,
        _request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        Ok(PermissionDecision::Allow)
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

// On Windows use the test binary as a child of the real shell. This works
// without Unix utilities or PowerShell startup latency inside 250ms timeouts.
// Discard the libtest banner on stdout. The probes use the captured stderr.
fn shell_probe(unix: &str, case: &str) -> String {
    if cfg!(windows) {
        // For deadline tests, have cmd emit the synthetic secret itself before
        // it starts the sleeping child. Cold executable loading or antivirus
        // scans must not race the 250/350ms partial-output assertions.
        let prefix = match case {
            "timeout" => "echo before %T107_TIMEOUT_TOKEN% after&&",
            "bg_timeout" => "echo timeout-prefix %T107_BG_TIMEOUT_TOKEN%&&",
            "error" => "echo prefix %T107_ERR_TOKEN% suffix&&",
            _ => "",
        };
        format!(
            r"{prefix}set TC_PROBE={case}&&.\probe.exe --exact windows_secret_probe --nocapture >NUL"
        )
    } else {
        unix.to_owned()
    }
}

#[cfg(windows)]
#[test]
fn windows_secret_probe() {
    let Ok(case) = std::env::var("TC_PROBE") else {
        return;
    };
    let read = |key| std::env::var(key).expect("injected probe variable");
    let length = |label: &str, value: String| eprintln!("{label}={}\n{value}", value.len());
    let pause = || std::thread::sleep(Duration::from_secs(30));
    match case.as_str() {
        "foreground" => length("len", read("T107_FG_TOKEN")),
        "missing" => {
            assert!(std::env::var_os("T107_MISSING_TOKEN").is_none());
            eprintln!("not-set\nordinary-output-42");
        }
        "multiple" => {
            let long = read("T107_LONG_TOKEN");
            eprintln!("{long}|{}|{long}|unchanged", read("T107_TOKEN"));
        }
        "tiny" => {
            let value = read("T107_TINY_TOKEN");
            eprintln!("tiny={value} len={}", value.len());
        }
        "six" => eprintln!("six={}", read("T107_SIX_TOKEN")),
        "user" => {
            length("probe-len", read("T107_SCRUB_PROBE_API_KEY"));
            length("user-len", read("T107_USER_API_KEY"));
        }
        "scrub" => {
            assert!(std::env::var_os("T107_SCRUB_PROBE_API_KEY").is_none());
            eprintln!("scrubbed-ok");
        }
        "timeout" | "bg_timeout" | "error" => pause(),
        "background" => {
            length("bg-len", read("T107_BG_TOKEN"));
            eprintln!("tail-ordinary");
        }
        "split" => {
            let secret = read("T107_SPLIT_TOKEN");
            let (a, b) = secret.split_at(12);
            eprint!("before {a}");
            std::thread::sleep(Duration::from_millis(500));
            eprintln!("{b} after");
        }
        "kill" => {
            eprintln!("kill-prefix {}", read("T107_KILL_TOKEN"));
            pause();
        }
        _ => panic!("unknown probe"),
    }
}

struct ShellHarness {
    temp: TempDir,
    session: Uuid,
    cancel: CancellationToken,
}

impl ShellHarness {
    fn new() -> Self {
        let temp = TempDir::new().expect("tempdir");
        #[cfg(windows)]
        {
            let exe = std::env::current_exe().expect("test executable");
            let dest = temp.path().join("probe.exe");
            if std::fs::hard_link(&exe, &dest).is_err() {
                std::fs::copy(exe, dest).expect("copy probe across volumes");
            }
        }
        Self {
            temp,
            session: Uuid::new_v4(),
            cancel: CancellationToken::new(),
        }
    }

    fn workspace(&self) -> &Path {
        self.temp.path()
    }

    fn ctx(&self) -> ToolContext {
        ToolContext {
            session_id: self.session,
            message_id: Uuid::new_v4(),
            call_id: "env-secrets-test-call".to_owned(),
            workspace_root: self.temp.path().to_path_buf(),
            working_dir: self.temp.path().to_path_buf(),
            agent_mode: AgentMode::Build,
            cancel: self.cancel.clone(),
            file_tracker: Arc::new(NoopFileTracker),
            snapshots: Arc::new(NoopSnapshotManager),
            lsp_client: None,
            permission_requester: Arc::new(AllowAllPermissions),
            events: EventBus::default(),
        }
    }

    fn log_root(&self) -> PathBuf {
        self.temp.path().join("state").join("background-shells")
    }
}

fn provider(pairs: &[(&str, &str)]) -> Arc<dyn EnvSecretProvider> {
    let map: BTreeMap<String, String> = pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    Arc::new(StaticEnvSecrets::new(map))
}

fn bash(provider: Option<Arc<dyn EnvSecretProvider>>, log_root: Option<PathBuf>) -> BashTool {
    let mut tool = match log_root {
        Some(root) => BashTool::with_log_root(root),
        None => BashTool::new(),
    };
    if let Some(provider) = provider {
        tool = tool.with_env_secrets(provider);
    }
    tool
}

fn shell_id_from(content: &str) -> String {
    content
        .lines()
        .find_map(|line| line.strip_prefix("Shell ID: "))
        .map(|value| value.trim().to_owned())
        .unwrap_or_else(|| panic!("no Shell ID line in:\n{content}"))
}

async fn wait_for_finish(
    harness: &ShellHarness,
    output: &BashOutputTool,
    shell_id: &str,
) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let result = output
            .execute(
                json!({ "shell_id": shell_id, "wait_ms": 500 }),
                &harness.ctx(),
            )
            .await
            .expect("bash_output while waiting");
        if result.content.contains("Status: exited")
            || result.content.contains("Status: killed")
            || result.content.contains("Status: timed_out")
        {
            return result.content;
        }
        if Instant::now() >= deadline {
            panic!(
                "background shell did not finish; last output:\n{}",
                result.content
            );
        }
    }
}

/// Set a process environment variable for one test and remove it on drop.
struct EnvGuard {
    name: &'static str,
}

impl EnvGuard {
    fn set(name: &'static str, value: &str) -> Self {
        std::env::set_var(name, value);
        Self { name }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        std::env::remove_var(self.name);
    }
}

// ---------------------------------------------------------------------------
// Foreground bash
// ---------------------------------------------------------------------------

#[tokio::test]
async fn foreground_injects_the_secret_and_redacts_printenv_output() {
    let harness = ShellHarness::new();
    let secret = "t107-foreground-secret-AAA";
    let tool = bash(Some(provider(&[("T107_FG_TOKEN", secret)])), None);
    let result = tool
        .execute(
            json!({
                "command": shell_probe("printf 'len=%s\\n' \"${#T107_FG_TOKEN}\"; printenv T107_FG_TOKEN", "foreground")
            }),
            &harness.ctx(),
        )
        .await
        .expect("foreground bash");
    assert!(
        result.content.contains("len=26"),
        "content:\n{}",
        result.content
    );
    assert!(
        result.content.contains("***"),
        "content:\n{}",
        result.content
    );
    assert!(
        !result.content.contains(secret),
        "secret leaked:\n{}",
        result.content
    );
    assert!(
        result.content.ends_with("Exit code: 0\n"),
        "content:\n{}",
        result.content
    );
}

#[tokio::test]
async fn foreground_missing_secret_is_not_set_and_non_secret_output_is_unchanged() {
    let harness = ShellHarness::new();
    let tool = bash(
        Some(provider(&[("T107_OTHER_TOKEN", "other-secret-123")])),
        None,
    );
    let result = tool
        .execute(
            json!({
                "command": shell_probe("if [ \"${T107_MISSING_TOKEN+x}\" = x ]; then echo LEAKED-ENV; else echo not-set; fi; echo ordinary-output-42", "missing")
            }),
            &harness.ctx(),
        )
        .await
        .expect("foreground bash");
    assert!(
        result.content.contains("not-set"),
        "content:\n{}",
        result.content
    );
    assert!(
        result.content.contains("ordinary-output-42"),
        "content:\n{}",
        result.content
    );
    assert!(
        !result.content.contains("LEAKED-ENV"),
        "content:\n{}",
        result.content
    );
    assert!(!result.content.contains("other-secret-123"));
}

#[tokio::test]
async fn foreground_redacts_multiple_exact_occurrences_longest_first() {
    let harness = ShellHarness::new();
    let short = "t107-short-token";
    let long = "t107-short-token-extended";
    let tool = bash(
        Some(provider(&[
            ("T107_TOKEN", short),
            ("T107_LONG_TOKEN", long),
        ])),
        None,
    );
    let result = tool
        .execute(
            json!({
                "command": shell_probe("printf '%s|%s|%s|unchanged\\n' \"$T107_LONG_TOKEN\" \"$T107_TOKEN\" \"$T107_LONG_TOKEN\"", "multiple")
            }),
            &harness.ctx(),
        )
        .await
        .expect("foreground bash");
    assert!(
        result.content.contains("***|***|***|unchanged"),
        "content:\n{}",
        result.content
    );
    assert!(
        !result.content.contains("t107-short-token"),
        "content:\n{}",
        result.content
    );
    assert!(
        !result.content.contains("extended"),
        "content:\n{}",
        result.content
    );
}

#[tokio::test]
async fn foreground_short_secret_is_injected_but_not_redacted() {
    let harness = ShellHarness::new();
    // Five bytes: below the 6-byte redaction threshold (documented limit).
    let tool = bash(Some(provider(&[("T107_TINY_TOKEN", "abcde")])), None);
    let result = tool
        .execute(
            json!({ "command": shell_probe("printf 'tiny=%s len=%s\\n' \"$T107_TINY_TOKEN\" \"${#T107_TINY_TOKEN}\"", "tiny") }),
            &harness.ctx(),
        )
        .await
        .expect("foreground bash");
    assert!(
        result.content.contains("tiny=abcde len=5"),
        "content:\n{}",
        result.content
    );

    // Exactly six bytes is redacted.
    let six = bash(Some(provider(&[("T107_SIX_TOKEN", "abcdef")])), None);
    let result = six
        .execute(
            json!({ "command": shell_probe("printf 'six=%s\\n' \"$T107_SIX_TOKEN\"", "six") }),
            &harness.ctx(),
        )
        .await
        .expect("foreground bash six");
    assert!(
        result.content.contains("six=***"),
        "content:\n{}",
        result.content
    );
    assert!(!result.content.contains("six=abcdef"));
}

#[tokio::test]
async fn provider_api_keys_are_scrubbed_before_user_defined_secret_injection() {
    let harness = ShellHarness::new();
    // Provider-style process key: must be scrubbed from the child environment.
    let _scrubbed = EnvGuard::set("T107_SCRUB_PROBE_API_KEY", "process-provider-key-999");
    // A user-defined `*_API_KEY` secret: injected AFTER the scrub, so the
    // user's explicit secret wins for the same variable name.
    let user_secret = "user-defined-api-key-secret-321";
    let tool = bash(
        Some(provider(&[
            ("T107_SCRUB_PROBE_API_KEY", user_secret),
            ("T107_USER_API_KEY", "user-other-api-key-654"),
        ])),
        None,
    );
    let result = tool
        .execute(
            json!({
                "command": shell_probe("if [ \"${T107_SCRUB_PROBE_API_KEY+x}\" = x ]; then printf 'probe-len=%s\\n' \"${#T107_SCRUB_PROBE_API_KEY}\"; printenv T107_SCRUB_PROBE_API_KEY; else echo scrub-failed; fi; printf 'user-len=%s\\n' \"${#T107_USER_API_KEY}\"; printenv T107_USER_API_KEY", "user")
            }),
            &harness.ctx(),
        )
        .await
        .expect("foreground bash");
    assert!(
        !result.content.contains("scrub-failed"),
        "content:\n{}",
        result.content
    );
    // User secret (31 bytes) replaced the scrubbed provider value.
    assert!(
        result.content.contains("probe-len=31"),
        "content:\n{}",
        result.content
    );
    assert!(
        result.content.contains("user-len=22"),
        "content:\n{}",
        result.content
    );
    assert!(
        result.content.contains("***"),
        "content:\n{}",
        result.content
    );
    assert!(
        !result.content.contains(user_secret),
        "content:\n{}",
        result.content
    );
    assert!(!result.content.contains("process-provider-key-999"));
    assert!(!result.content.contains("user-other-api-key-654"));

    // Without a user secret for the provider name, the process value is gone.
    let harness = ShellHarness::new();
    let scrubbed_only = bash(None, None);
    let result = scrubbed_only
        .execute(
            json!({
                "command": shell_probe("if [ \"${T107_SCRUB_PROBE_API_KEY+x}\" = x ]; then echo LEAKED; else echo scrubbed-ok; fi", "scrub")
            }),
            &harness.ctx(),
        )
        .await
        .expect("foreground bash");
    assert!(
        result.content.contains("scrubbed-ok"),
        "content:\n{}",
        result.content
    );
    assert!(!result.content.contains("LEAKED"));
}

#[tokio::test]
async fn foreground_timeout_partial_output_is_redacted() {
    let harness = ShellHarness::new();
    let secret = "t107-timeout-secret-777";
    let tool = bash(Some(provider(&[("T107_TIMEOUT_TOKEN", secret)])), None);
    let error = tool
        .execute(
            json!({
                "command": shell_probe("printf 'before %s after\\n' \"$T107_TIMEOUT_TOKEN\"; sleep 5", "timeout"),
                "timeout_ms": 250
            }),
            &harness.ctx(),
        )
        .await
        .expect_err("command must time out");
    let message = match error {
        ToolError::Timeout(message) => message,
        other => panic!("expected timeout, got {other:?}"),
    };
    assert!(message.contains("partial output"), "message:\n{message}");
    assert!(message.contains("before *** after"), "message:\n{message}");
    assert!(
        !message.contains(secret),
        "secret leaked in timeout:\n{message}"
    );
}

#[derive(Debug)]
struct CancelDuringPreparation(CancellationToken);

impl EnvSecretProvider for CancelDuringPreparation {
    fn resolve(&self) -> Result<BTreeMap<String, String>, String> {
        Ok(BTreeMap::new())
    }

    fn redaction_values(&self) -> Result<Vec<String>, String> {
        // Deterministic stop after permission, just before command setup.
        self.0.cancel();
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn a_directory_changed_during_command_setup_is_not_used_for_launch() {
    use opencode_tools::bash::with_checked_foreground_launch;
    use std::sync::atomic::{AtomicUsize, Ordering};

    for mut args in [
        json!({"command":"echo ran > marker.txt","background":true}),
        json!({"command":"echo ran > marker.txt","yield_ms":100}),
        json!({"command":"echo ran > marker.txt"}),
        json!({"command":r#"echo "quoted" > marker.txt"#}),
    ] {
        let harness = ShellHarness::new();
        let ctx = harness.ctx();
        let path = harness.workspace().join("reviewed");
        std::fs::create_dir(&path).unwrap();
        args["workdir"] = json!("reviewed");
        let checks = AtomicUsize::new(0);
        let tool = bash(None, Some(harness.log_root()));
        let result = with_checked_foreground_launch(
            tool.execute(args.clone(), &ctx),
            move || {
                if checks.fetch_add(1, Ordering::Relaxed) == 1 {
                    std::fs::remove_dir(&path).unwrap();
                }
                true
            },
            || panic!("started a command after the approved directory was removed"),
        )
        .await;
        assert!(
            matches!(&result,Err(ToolError::InvalidInput(msg)) if msg.contains("working directory changed")),
            "{args}: {result:?}"
        );
        assert!(BackgroundShells::global().is_empty(ctx.session_id));
        assert!(!harness.log_root().exists());
    }
}

#[test]
fn retiring_a_log_preserves_a_replacement_file_and_cannot_reopen_after_close() {
    use opencode_core::background_shells::ShellEntry;
    use std::fs::OpenOptions;

    let h = ShellHarness::new();
    let job = ShellEntry::new(h.session, h.workspace(), "test", None);
    let writer = job.create_log(&h.log_root(), OpenOptions::new()).unwrap();
    let path = job.log_path().unwrap();
    let moved = path.with_extension("saved");
    std::fs::rename(path, &moved).unwrap();
    std::fs::write(path, "new owner").unwrap();
    job.discard_log();
    drop(writer);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "new owner");
    assert!(moved.is_file());
    assert!(job.create_log(&h.log_root(), OpenOptions::new()).is_err());
    let late = ShellEntry::new(h.session, h.workspace(), "late", None);
    late.discard_log();
    assert!(late.create_log(&h.log_root(), OpenOptions::new()).is_err());
    assert!(late.log_path().is_none());
}

#[test]
fn a_display_path_never_authorizes_removing_an_unrelated_log() {
    use opencode_core::background_shells::{shell_log_path, ShellEntry};

    let h = ShellHarness::new();
    let recorded = ShellEntry::new(h.session, h.workspace(), "display", None);
    let path = shell_log_path(&h.log_root(), h.session, recorded.id()).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    recorded.set_log_path(path.clone());
    std::fs::write(&path, "later file").unwrap();
    recorded.discard_log();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "later file");
    let other = ShellEntry::new(h.session, h.workspace(), "other", None);
    other.set_log_path(path.clone());
    other.discard_log();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "later file");
}

#[test]
fn concurrent_log_creation_and_last_file_cleanup_preserve_the_new_writer() {
    use opencode_core::background_shells::{session_log_dir, ShellEntry};
    use std::fs::OpenOptions;
    use std::io::Write;
    let h = ShellHarness::new();
    let root = h.log_root();
    let dir = session_log_dir(&root, h.session);
    for _ in 0..12 {
        let old = ShellEntry::new(h.session, h.workspace(), "before", None);
        let next = ShellEntry::new(h.session, h.workspace(), "after", None);
        drop(old.create_log(&root, OpenOptions::new()).unwrap());
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                old.discard_log();
            });
            start.wait();
            let mut file = next.create_log(&root, OpenOptions::new()).unwrap();
            file.write_all(b"new log").unwrap();
        });
        assert!(!old.log_path().unwrap().exists());
        assert_eq!(
            std::fs::read_to_string(next.log_path().unwrap()).unwrap(),
            "new log"
        );
        next.discard_log();
        assert!(!dir.exists());
    }
}

#[cfg(unix)]
#[test]
fn retired_output_never_follows_a_replaced_private_directory() {
    use opencode_core::background_shells::{session_log_dir, ShellEntry};
    use std::fs::OpenOptions;
    let h = ShellHarness::new();
    let root = h.log_root();
    let dir = session_log_dir(&root, h.session);
    let job = ShellEntry::new(h.session, h.workspace(), "original", None);
    drop(job.create_log(&root, OpenOptions::new()).unwrap());
    let path = job.log_path().unwrap();
    let moved = h.workspace().join("retained");
    std::fs::rename(&dir, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &dir).unwrap();
    job.discard_log();
    assert!(moved.join(path.file_name().unwrap()).is_file());
    let new = ShellEntry::new(h.session, h.workspace(), "new", None);
    assert!(new.create_log(&root, OpenOptions::new()).is_err());
    assert_eq!(std::fs::read_dir(&moved).unwrap().count(), 1);
}

#[tokio::test]
async fn failed_start_keeps_the_oldest_notice_and_its_full_log() {
    use opencode_core::background_shells::{
        shell_log_path, ShellCompletion, ShellEntry, ShellStatus, MAX_SHELLS_PER_SESSION,
    };
    let harness = ShellHarness::new();
    let ctx = harness.ctx();
    let registry = BackgroundShells::global();
    let finish = |entry: &ShellEntry| {
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: entry.started_at() + 1,
        })
    };
    let entry = || {
        Arc::new(ShellEntry::new(
            ctx.session_id,
            harness.workspace(),
            "test",
            None,
        ))
    };
    let old = entry();
    let path = shell_log_path(&harness.log_root(), ctx.session_id, old.id()).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "previous output").unwrap();
    old.set_log_path(path.clone());
    registry.register(old.clone()).unwrap();
    finish(&old);
    for _ in 1..MAX_SHELLS_PER_SESSION {
        registry.register(entry()).unwrap();
    }
    let tool = bash(
        Some(Arc::new(CancelDuringPreparation(ctx.cancel.clone()))),
        Some(harness.log_root()),
    );
    let result = tool
        .execute(json!({"command":"echo ignored","background":true}), &ctx)
        .await;
    assert!(matches!(result, Err(ToolError::Cancelled)));
    assert_eq!(registry.len(ctx.session_id), MAX_SHELLS_PER_SESSION);
    assert!(Arc::ptr_eq(&registry.list(ctx.session_id)[0], &old));
    assert_eq!(registry.pending_notice_count(ctx.session_id), 1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "previous output");
    registry
        .reserve_start(ctx.session_id, harness.workspace())
        .unwrap()
        .register(entry())
        .unwrap();
    assert!(!path.exists());
    for job in registry.list(ctx.session_id) {
        finish(&job);
    }
    registry.remove_finished(ctx.session_id);
}

#[tokio::test]
async fn shutting_down_a_workspace_during_preparation_withdraws_only_that_launch() {
    #[derive(Debug)]
    struct Shutdown(PathBuf);
    impl EnvSecretProvider for Shutdown {
        fn resolve(&self) -> Result<BTreeMap<String, String>, String> {
            BackgroundShells::global().request_kill_workspace(&self.0);
            Ok(BTreeMap::new())
        }
    }
    for args in [
        json!({"command":"echo ran > marker","background":true}),
        json!({"command":"echo ran > marker","yield_ms":100}),
    ] {
        let harness = ShellHarness::new();
        let ctx = harness.ctx();
        let tool = bash(
            Some(Arc::new(Shutdown(ctx.workspace_root.clone()))),
            Some(harness.log_root()),
        );
        let result = tool.execute(args, &ctx).await;
        assert!(matches!(result, Err(ToolError::Cancelled)), "{result:?}");
        assert!(!ctx.cancel.is_cancelled());
        assert!(!harness.log_root().exists());
        assert!(!harness.workspace().join("marker").exists());
        assert!(BackgroundShells::global().is_empty(ctx.session_id));
    }
}

#[tokio::test]
async fn stopping_during_command_preparation_never_spawns_or_reserves_a_shell() {
    for args in [
        json!({"command":"echo ran > marker.txt","background":true}),
        json!({"command":"echo ran > marker.txt","yield_ms":100}),
        json!({"command":"echo ran > marker.txt"}),
        json!({"command":r#"echo "quoted" > marker.txt"#}),
    ] {
        let harness = ShellHarness::new();
        let ctx = harness.ctx();
        let tool = bash(
            Some(Arc::new(CancelDuringPreparation(ctx.cancel.clone()))),
            Some(harness.log_root()),
        );
        let registry = BackgroundShells::global();
        let result = tool.execute(args.clone(), &ctx).await;
        let registered = !registry.is_empty(ctx.session_id);
        if registered {
            registry
                .shutdown_session(ctx.session_id, Duration::from_secs(3))
                .await;
        }
        assert!(ctx.cancel.is_cancelled());
        assert!(
            matches!(result, Err(ToolError::Cancelled)),
            "{args}: {result:?}"
        );
        assert!(!registered, "{args}");
        assert!(!harness.workspace().join("marker.txt").exists(), "{args}");
        assert!(!harness.log_root().exists(), "{args}");
        assert!(registry
            .reserve_worktree_removal(harness.workspace())
            .is_some());
    }
}

#[tokio::test]
async fn a_corrupt_secrets_provider_fails_the_shell_cleanly_without_spawning() {
    let harness = ShellHarness::new();
    let start = Instant::now();
    let tool = bash(
        Some(Arc::new(FailingEnvSecrets::new(
            "env secret store `/tmp/secrets.json` is unreadable or corrupt (invalid JSON); fix or remove the file — it was not modified",
        ))),
        None,
    );
    let error = tool
        .execute(
            json!({ "command": "echo ran > marker.txt" }),
            &harness.ctx(),
        )
        .await
        .expect_err("corrupt store must fail the call");
    let message = error.to_string();
    assert!(
        message.contains("could not load env secrets"),
        "message:\n{message}"
    );
    assert!(message.contains("corrupt"), "message:\n{message}");
    assert!(start.elapsed() < Duration::from_secs(3));
    assert!(
        !harness.workspace().join("marker.txt").exists(),
        "shell must not spawn"
    );
}

#[tokio::test]
async fn without_a_provider_the_bash_tool_keeps_its_previous_behavior() {
    let harness = ShellHarness::new();
    let result = bash(None, None)
        .execute(json!({ "command": "echo plain-ok" }), &harness.ctx())
        .await
        .expect("plain bash");
    assert!(result.content.contains("plain-ok"));
    assert!(result.content.ends_with("Exit code: 0\n"));
}

// ---------------------------------------------------------------------------
// Background shells
// ---------------------------------------------------------------------------

#[tokio::test]
async fn background_injects_the_secret_and_redacts_tail_wait_notice_and_log() {
    let harness = ShellHarness::new();
    let secret = "t107-background-secret-AAA";
    let log_root = harness.log_root();
    let spawn_tool = bash(
        Some(provider(&[("T107_BG_TOKEN", secret)])),
        Some(log_root.clone()),
    );
    let spawn = spawn_tool
        .execute(
            json!({
                "command": shell_probe("printf 'bg-len=%s\\n' \"${#T107_BG_TOKEN}\"; printenv T107_BG_TOKEN; printf 'tail-ordinary\\n'", "background"),
                "background": true
            }),
            &harness.ctx(),
        )
        .await
        .expect("background spawn");
    let shell_id = shell_id_from(&spawn.content);
    // The spawn result already labels the full log as redacted and never
    // contains the secret.
    assert!(
        spawn.content.contains("Full log (redacted):"),
        "spawn:\n{}",
        spawn.content
    );
    assert!(!spawn.content.contains(secret));
    assert_eq!(spawn.metadata["log_redacted"], json!(true));

    // bash_output: bounded tail is redacted, notice stays pending.
    let output = BashOutputTool::new();
    let tail = wait_for_finish(&harness, &output, &shell_id).await;
    assert!(tail.contains("bg-len=26"), "tail:\n{tail}");
    assert!(tail.contains("***"), "tail:\n{tail}");
    assert!(tail.contains("tail-ordinary"), "tail:\n{tail}");
    assert!(tail.contains("Full log (redacted):"), "tail:\n{tail}");
    assert!(!tail.contains(secret), "secret leaked in tail:\n{tail}");

    // Completion notice: the synthetic user message is model-facing too.
    let notices = BackgroundShells::global().take_pending_notices(harness.session);
    assert_eq!(notices.len(), 1, "one completion notice");
    let notice = &notices[0];
    assert!(
        notice.output_tail.contains("***"),
        "notice tail:\n{}",
        notice.output_tail
    );
    assert!(
        notice.output_tail.contains("bg-len=26"),
        "notice tail:\n{}",
        notice.output_tail
    );
    assert!(
        !notice.output_tail.contains(secret),
        "notice tail leaked:\n{}",
        notice.output_tail
    );
    let rendered = notice.render();
    assert!(rendered.contains("***"), "rendered:\n{rendered}");
    assert!(
        !rendered.contains(secret),
        "notice render leaked:\n{rendered}"
    );

    // bash_wait: final inline result is redacted as well.
    let waited = BashWaitTool::new()
        .execute(
            json!({ "shell_id": shell_id, "timeout_ms": 5000 }),
            &harness.ctx(),
        )
        .await
        .expect("bash_wait");
    assert!(
        waited.content.contains("bg-len=26"),
        "wait:\n{}",
        waited.content
    );
    assert!(waited.content.contains("***"), "wait:\n{}", waited.content);
    assert!(
        !waited.content.contains(secret),
        "secret leaked in wait:\n{}",
        waited.content
    );

    // The full log file on disk is redacted too.
    let log_path = notice
        .log_path
        .clone()
        .expect("full log path present in notice");
    let log = std::fs::read_to_string(&log_path).expect("read full log");
    assert!(log.contains("bg-len=26"), "log:\n{log}");
    assert!(log.contains("***"), "log:\n{log}");
    assert!(log.contains("tail-ordinary"), "log:\n{log}");
    assert!(!log.contains(secret), "secret leaked in full log:\n{log}");
    assert!(
        Path::new(&log_path).starts_with(&log_root),
        "log under log root"
    );
    // No other log file holds the raw value either.
    for entry in std::fs::read_dir(Path::new(&log_path).parent().expect("session log dir"))
        .expect("read log dir")
    {
        let text = std::fs::read_to_string(entry.expect("entry").path()).expect("read log");
        assert!(!text.contains(secret));
    }
}

#[tokio::test]
async fn background_secret_split_across_pipe_chunks_is_redacted_in_tail_and_log() {
    let harness = ShellHarness::new();
    let secret = "split-background-secret-9876";
    let log_root = harness.log_root();
    let spawn_tool = bash(
        Some(provider(&[("T107_SPLIT_TOKEN", secret)])),
        Some(log_root),
    );
    let spawn = spawn_tool
        .execute(
            json!({
                "command": shell_probe("a=$(printf '%s' \"$T107_SPLIT_TOKEN\" | cut -c1-12); b=$(printf '%s' \"$T107_SPLIT_TOKEN\" | cut -c13-); printf 'before %s' \"$a\"; sleep 0.5; printf '%s after\\n' \"$b\"", "split"),
                "background": true
            }),
            &harness.ctx(),
        )
        .await
        .expect("background spawn");
    let shell_id = shell_id_from(&spawn.content);
    let output = BashOutputTool::new();
    let tail = wait_for_finish(&harness, &output, &shell_id).await;
    assert!(tail.contains("before *** after"), "tail:\n{tail}");
    assert!(!tail.contains("split-background"), "tail leaked:\n{tail}");
    assert!(!tail.contains("secret-9876"), "tail leaked:\n{tail}");

    let wait = BashWaitTool::new()
        .execute(
            json!({ "shell_id": shell_id, "timeout_ms": 5000 }),
            &harness.ctx(),
        )
        .await
        .expect("bash_wait");
    assert!(
        wait.content.contains("before *** after"),
        "wait:\n{}",
        wait.content
    );
    assert!(
        !wait.content.contains(secret),
        "wait leaked:\n{}",
        wait.content
    );

    let log_path = wait.metadata["log_path"]
        .as_str()
        .expect("log path in wait metadata")
        .to_owned();
    let log = std::fs::read_to_string(&log_path).expect("read log");
    assert!(log.contains("before *** after"), "log:\n{log}");
    assert!(!log.contains(secret), "log leaked:\n{log}");
    assert!(!log.contains("split-background"), "log leaked:\n{log}");
}

#[tokio::test]
async fn background_kill_output_is_redacted() {
    let harness = ShellHarness::new();
    let secret = "t107-kill-secret-456";
    let tool = bash(Some(provider(&[("T107_KILL_TOKEN", secret)])), None);
    let spawn = tool
        .execute(
            json!({
                "command": shell_probe("printf 'kill-prefix %s\\n' \"$T107_KILL_TOKEN\"; sleep 30", "kill"),
                "background": true
            }),
            &harness.ctx(),
        )
        .await
        .expect("background spawn");
    let shell_id = shell_id_from(&spawn.content);
    // Wait until the secret line has been captured before killing.
    let output = BashOutputTool::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let tail = output
            .execute(
                json!({ "shell_id": shell_id, "wait_ms": 200 }),
                &harness.ctx(),
            )
            .await
            .expect("bash_output");
        // The prefix and redaction may arrive in different pipe reads.
        // No intermediate frame may reveal even part of the secret.
        assert!(!tail.content.contains(secret));
        assert!(!tail.content.contains("t107-kill"));
        if tail.content.contains("kill-prefix ***") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "secret line never appeared:\n{}",
            tail.content
        );
    }
    let killed = BashKillTool::new()
        .execute(json!({ "shell_id": shell_id }), &harness.ctx())
        .await
        .expect("bash_kill");
    assert!(
        killed.content.contains("Status: killed"),
        "kill:\n{}",
        killed.content
    );
    assert!(
        killed.content.contains("kill-prefix ***"),
        "kill:\n{}",
        killed.content
    );
    assert!(
        !killed.content.contains(secret),
        "kill leaked:\n{}",
        killed.content
    );
    // The completion notice was claimed inline and is not re-delivered.
    assert!(BackgroundShells::global()
        .take_pending_notices(harness.session)
        .is_empty());
}

#[tokio::test]
async fn background_timeout_output_and_log_are_redacted() {
    let harness = ShellHarness::new();
    let secret = "t107-bg-timeout-secret-789";
    let log_root = harness.log_root();
    let tool = bash(
        Some(provider(&[("T107_BG_TIMEOUT_TOKEN", secret)])),
        Some(log_root),
    );
    let spawn = tool
        .execute(
            json!({
                "command": shell_probe("printf 'timeout-prefix %s\\n' \"$T107_BG_TIMEOUT_TOKEN\"; sleep 30", "bg_timeout"),
                "background": true,
                "timeout_ms": 350
            }),
            &harness.ctx(),
        )
        .await
        .expect("background timeout spawn");
    let shell_id = shell_id_from(&spawn.content);
    let waited = BashWaitTool::new()
        .execute(
            json!({ "shell_id": shell_id, "timeout_ms": 8000 }),
            &harness.ctx(),
        )
        .await
        .expect("bash_wait");
    assert!(
        waited.content.contains("Status: timed_out"),
        "wait:\n{}",
        waited.content
    );
    assert!(
        waited.content.contains("timeout-prefix ***"),
        "wait:\n{}",
        waited.content
    );
    assert!(
        !waited.content.contains(secret),
        "wait leaked:\n{}",
        waited.content
    );
    let log_path = waited.metadata["log_path"]
        .as_str()
        .expect("log path")
        .to_owned();
    let log = std::fs::read_to_string(&log_path).expect("read log");
    assert!(log.contains("timeout-prefix ***"), "log:\n{log}");
    assert!(!log.contains(secret), "log leaked:\n{log}");
}

// ---------------------------------------------------------------------------
// RedactingTool: generic tool results (read/grep/MCP/browser/...)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn redacting_tool_scrubs_a_read_tool_result_that_contains_a_secret() {
    let harness = ShellHarness::new();
    let secret = "t107-file-secret-555";
    std::fs::write(
        harness.workspace().join("leak.txt"),
        format!("line one\nvalue: {secret}\nline three\n"),
    )
    .expect("write fixture");
    let wrapped = RedactingTool::new(
        Arc::new(ReadTool::new()),
        provider(&[("T107_FILE_TOKEN", secret)]),
    );
    // Delegation is transparent.
    assert_eq!(wrapped.name(), "read");
    assert_eq!(wrapped.definition().name, "read");
    assert!(wrapped.is_read_only());
    assert_eq!(
        wrapped.permission_action(),
        ReadTool::new().permission_action()
    );

    let output = wrapped
        .execute(json!({ "path": "leak.txt" }), &harness.ctx())
        .await
        .expect("wrapped read");
    assert!(
        output.content.contains("value: ***"),
        "content:\n{}",
        output.content
    );
    assert!(
        !output.content.contains(secret),
        "secret leaked:\n{}",
        output.content
    );
    assert!(
        output.content.contains("line three"),
        "content:\n{}",
        output.content
    );

    // Without a matching secret the same read is unchanged.
    let plain = RedactingTool::new(
        Arc::new(ReadTool::new()),
        provider(&[("T107_OTHER", "unrelated-secret-000")]),
    );
    let output = plain
        .execute(json!({ "path": "leak.txt" }), &harness.ctx())
        .await
        .expect("plain read");
    assert!(
        output.content.contains(secret),
        "content:\n{}",
        output.content
    );
}

#[tokio::test]
async fn redacting_tool_scrubs_error_text_and_passes_through_when_inactive_or_failing() {
    let harness = ShellHarness::new();
    let secret = "t107-error-secret-321";
    // A real failing bash timeout carries partial output in its error text.
    let wrapped = RedactingTool::new(
        Arc::new(bash(Some(provider(&[("T107_ERR_TOKEN", secret)])), None)),
        provider(&[("T107_ERR_TOKEN", secret)]),
    );
    let error = wrapped
        .execute(
            json!({
                "command": shell_probe("printf 'prefix %s suffix\\n' \"$T107_ERR_TOKEN\"; sleep 5", "error"),
                "timeout_ms": 250
            }),
            &harness.ctx(),
        )
        .await
        .expect_err("timeout");
    assert!(
        matches!(error, ToolError::Timeout(_)),
        "variant preserved: {error:?}"
    );
    let message = error.to_string();
    assert!(message.contains("prefix *** suffix"), "message:\n{message}");
    assert!(!message.contains(secret), "message leaked:\n{message}");

    // Failing provider: pass-through (the wrapped tool still works).
    let leak_file = harness.workspace().join("plain.txt");
    std::fs::write(&leak_file, "plain-content\n").expect("write fixture");
    let failing = RedactingTool::new(
        Arc::new(ReadTool::new()),
        Arc::new(FailingEnvSecrets::new("store unavailable")),
    );
    let output = failing
        .execute(json!({ "path": "plain.txt" }), &harness.ctx())
        .await
        .expect("read with failing provider");
    assert!(output.content.contains("plain-content"));

    // Empty provider: identity.
    let empty = RedactingTool::new(Arc::new(ReadTool::new()), provider(&[]));
    let output = empty
        .execute(json!({ "path": "plain.txt" }), &harness.ctx())
        .await
        .expect("read with empty provider");
    assert!(output.content.contains("plain-content"));
}

#[tokio::test]
async fn static_provider_redaction_values_include_every_value() {
    let map: BTreeMap<String, String> = [
        ("A_TOKEN".to_owned(), "alpha-secret-123".to_owned()),
        ("B_TOKEN".to_owned(), "beta-secret-456".to_owned()),
    ]
    .into_iter()
    .collect();
    let provider = StaticEnvSecrets::new(map);
    let values = provider.redaction_values().expect("redaction values");
    assert_eq!(values.len(), 2);
    assert!(values.contains(&"alpha-secret-123".to_owned()));
    assert!(values.contains(&"beta-secret-456".to_owned()));
}
