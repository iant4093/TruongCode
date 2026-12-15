//! Integration tests for the T1.B1 file tools: `InMemoryFileTracker`, `read`,
//! `write`, `edit` and `apply_patch`.
//!
//! Every test uses a `tempfile::TempDir` workspace and test-local mock
//! collaborators (recording permission requester, recording snapshot manager,
//! in-memory tracker, optional fake LSP). No network or real LSP is used.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use opencode_core::event::{AgentEvent, EventBus};
use opencode_core::file_tracker::FileTracker;
use opencode_core::lsp::{DiagnosticSeverity, LspClient, LspDiagnostic};
use opencode_core::mode::AgentMode;
use opencode_core::path_util::{normalize_path, resolve_path};
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
use opencode_core::tool::{Tool, ToolContext, ToolError, ToolOutput};

use opencode_tools::apply_patch::ApplyPatchTool;
use opencode_tools::edit::EditTool;
use opencode_tools::file_tracker::InMemoryFileTracker;
use opencode_tools::read::{ReadTool, DEFAULT_READ_LIMIT};
use opencode_tools::write::WriteTool;

// ---------------------------------------------------------------------------
// Test-local collaborators
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RecordingPermissions {
    requests: Mutex<Vec<(PermissionAction, String)>>,
    deny_target_containing: Mutex<Option<String>>,
}

impl RecordingPermissions {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn deny_target_containing(&self, needle: &str) {
        *self
            .deny_target_containing
            .lock()
            .expect("lock denied target") = Some(needle.to_owned());
    }

    fn requests(&self) -> Vec<(PermissionAction, String)> {
        self.requests
            .lock()
            .expect("lock permission requests")
            .clone()
    }
}

#[async_trait]
impl PermissionRequester for RecordingPermissions {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        let denied = self
            .deny_target_containing
            .lock()
            .expect("lock denied target")
            .as_deref()
            .is_some_and(|needle| request.target.contains(needle));
        self.requests
            .lock()
            .expect("lock permission requests")
            .push((request.action, request.target));
        if denied {
            Ok(PermissionDecision::Deny)
        } else {
            Ok(PermissionDecision::Allow)
        }
    }
}

#[derive(Clone)]
struct SnapshotCall {
    session_id: Uuid,
    message_id: Uuid,
    paths: Vec<PathBuf>,
    /// Bytes observed on disk at the moment the snapshot was requested.
    observed: Vec<Option<Vec<u8>>>,
}

#[derive(Default)]
struct RecordingSnapshots {
    calls: Mutex<Vec<SnapshotCall>>,
    fail: AtomicBool,
}

impl RecordingSnapshots {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn calls(&self) -> Vec<SnapshotCall> {
        self.calls.lock().expect("lock snapshot calls").clone()
    }

    fn fail_next(&self) {
        self.fail.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl SnapshotManager for RecordingSnapshots {
    async fn snapshot(
        &self,
        session_id: Uuid,
        message_id: Uuid,
        paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        let observed = paths
            .iter()
            .map(|path| std::fs::read(path).ok())
            .collect::<Vec<_>>();
        self.calls
            .lock()
            .expect("lock snapshot calls")
            .push(SnapshotCall {
                session_id,
                message_id,
                paths: paths.to_vec(),
                observed,
            });
        if self.fail.load(Ordering::SeqCst) {
            return Err(SnapshotError::Other("snapshot unavailable".to_owned()));
        }
        Ok(SnapshotRecord {
            id: Uuid::new_v4(),
            session_id,
            message_id,
            git_tree_oid: "test-tree".to_owned(),
            files: paths.iter().map(|path| normalize_path(path)).collect(),
            created_at: 0,
        })
    }

    async fn restore(&self, _snapshot_id: Uuid) -> Result<(), SnapshotError> {
        Ok(())
    }

    async fn latest(&self, _session_id: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        Ok(None)
    }
}

struct FakeLsp {
    calls: Mutex<Vec<PathBuf>>,
    diagnostics: Vec<LspDiagnostic>,
}

impl FakeLsp {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            diagnostics: vec![LspDiagnostic {
                path: PathBuf::from("/diagnostic/path.rs"),
                line: 2,
                column: 3,
                severity: DiagnosticSeverity::Warning,
                message: "test diagnostic".to_owned(),
                source: Some("test-lsp".to_owned()),
                code: Some("T001".to_owned()),
            }],
        })
    }

    fn calls(&self) -> Vec<PathBuf> {
        self.calls.lock().expect("lock lsp calls").clone()
    }

    fn expected_diagnostics(&self) -> Vec<LspDiagnostic> {
        self.diagnostics.clone()
    }
}

#[async_trait]
impl LspClient for FakeLsp {
    async fn diagnostics(&self, path: &Path) -> Vec<LspDiagnostic> {
        self.calls
            .lock()
            .expect("lock lsp calls")
            .push(path.to_path_buf());
        self.diagnostics.clone()
    }
}

struct Harness {
    temp: TempDir,
    ctx: ToolContext,
    permissions: Arc<RecordingPermissions>,
    snapshots: Arc<RecordingSnapshots>,
    tracker: Arc<dyn FileTracker>,
    receiver: broadcast::Receiver<AgentEvent>,
}

impl Harness {
    fn new(mode: AgentMode) -> Self {
        let temp = tempfile::tempdir().expect("create tempdir");
        let session_id = Uuid::new_v4();
        let message_id = Uuid::new_v4();
        let permissions = RecordingPermissions::new();
        let snapshots = RecordingSnapshots::new();
        let tracker: Arc<dyn FileTracker> = Arc::new(InMemoryFileTracker::new());
        let events = EventBus::default();
        let receiver = events.subscribe();
        let permission_requester: Arc<dyn PermissionRequester> = permissions.clone();
        let snapshot_manager: Arc<dyn SnapshotManager> = snapshots.clone();
        let ctx = ToolContext {
            session_id,
            message_id,
            call_id: "call-1".to_owned(),
            workspace_root: temp.path().to_path_buf(),
            working_dir: temp.path().to_path_buf(),
            agent_mode: mode,
            cancel: CancellationToken::new(),
            file_tracker: tracker.clone(),
            snapshots: snapshot_manager,
            lsp_client: None,
            permission_requester,
            events,
        };
        Self {
            temp,
            ctx,
            permissions,
            snapshots,
            tracker,
            receiver,
        }
    }

    fn enable_lsp(&mut self) -> Arc<FakeLsp> {
        let lsp = FakeLsp::new();
        let client: Arc<dyn LspClient> = lsp.clone();
        self.ctx.lsp_client = Some(client);
        lsp
    }

    fn root(&self) -> &Path {
        self.temp.path()
    }

    fn resolve(&self, relative: &str) -> PathBuf {
        self.ctx.resolve_path(relative)
    }

    fn write_fixture(&self, relative: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.root().join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create fixture parent directory");
        }
        std::fs::write(&path, content).expect("write fixture file");
        path
    }

    fn read_fixture(&self, relative: &str) -> String {
        std::fs::read_to_string(self.root().join(relative)).expect("read fixture file as text")
    }

    fn read_fixture_bytes(&self, relative: &str) -> Vec<u8> {
        std::fs::read(self.root().join(relative)).expect("read fixture bytes")
    }

    fn exists(&self, relative: &str) -> bool {
        self.root().join(relative).exists()
    }

    fn drain_events(&mut self) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.receiver.try_recv() {
            events.push(event);
        }
        events
    }
}

fn diagnostics_events(events: &[AgentEvent]) -> Vec<(String, Vec<LspDiagnostic>)> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::DiagnosticsUpdated {
                path, diagnostics, ..
            } => Some((path.clone(), diagnostics.clone())),
            _ => None,
        })
        .collect()
}

fn hash_of(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn expect_invalid_input(error: ToolError) -> String {
    match error {
        ToolError::InvalidInput(message) => message,
        other => panic!("expected ToolError::InvalidInput, got {other:?}"),
    }
}

async fn read_file(h: &Harness, relative: &str) -> ToolOutput {
    ReadTool::new()
        .execute(json!({"path": relative}), &h.ctx)
        .await
        .expect("read fixture with ReadTool")
}

// ---------------------------------------------------------------------------
// 1. InMemoryFileTracker
// ---------------------------------------------------------------------------

#[test]
fn file_tracker_records_gets_invalidates_and_clears() {
    let tracker = InMemoryFileTracker::new();
    let first = Path::new("/work/alpha.txt");
    let second = Path::new("/work/beta.txt");
    assert!(tracker.get(first).is_none());

    tracker.record(first, "hash-a");
    tracker.record(second, "hash-b");
    let record = tracker.get(first).expect("recorded file");
    assert_eq!(record.hash, "hash-a");
    assert_eq!(record.path, PathBuf::from("/work/alpha.txt"));
    assert_eq!(
        tracker.get(second).map(|record| record.hash),
        Some("hash-b".to_owned())
    );

    tracker.record(first, "hash-a2");
    assert_eq!(
        tracker.get(first).map(|record| record.hash),
        Some("hash-a2".to_owned())
    );

    tracker.invalidate(first);
    assert!(tracker.get(first).is_none());
    assert!(tracker.get(second).is_some());

    tracker.clear();
    assert!(tracker.get(second).is_none());
}

#[test]
fn file_tracker_normalizes_path_keys() {
    let tracker = InMemoryFileTracker::new();

    // Backslash and slash spellings address the same record, and the stored
    // FileRecord.path is the normalized key.
    tracker.record(Path::new("/work\\src\\main.rs"), "hash-backslash");
    let via_slash = tracker
        .get(Path::new("/work/src/main.rs"))
        .expect("normalized lookup");
    assert_eq!(via_slash.hash, "hash-backslash");
    assert_eq!(via_slash.path, PathBuf::from("/work/src/main.rs"));

    // Lexical `.` / `..` components are collapsed.
    tracker.record(Path::new("/work/./nested/../notes.txt"), "hash-dots");
    assert_eq!(
        tracker
            .get(Path::new("/work/notes.txt"))
            .map(|record| record.hash),
        Some("hash-dots".to_owned())
    );
    tracker.invalidate(Path::new("/work\\src\\main.rs"));
    assert!(tracker.get(Path::new("/work/src/main.rs")).is_none());
    assert!(tracker.get(Path::new("/work/notes.txt")).is_some());
}

#[test]
fn file_tracker_is_thread_safe_under_concurrent_use() {
    let tracker = Arc::new(InMemoryFileTracker::new());
    let mut handles = Vec::new();
    for worker in 0..8usize {
        let tracker = Arc::clone(&tracker);
        handles.push(std::thread::spawn(move || {
            for index in 0..50usize {
                let path = PathBuf::from(format!("/work/worker-{worker}/file-{index}.txt"));
                let hash = format!("hash-{worker}-{index}");
                tracker.record(&path, &hash);
                assert_eq!(tracker.get(&path).map(|record| record.hash), Some(hash));
            }
        }));
    }
    for handle in handles {
        handle.join().expect("worker thread joins");
    }
    for worker in 0..8usize {
        for index in 0..50usize {
            let path = PathBuf::from(format!("/work/worker-{worker}/file-{index}.txt"));
            assert!(tracker.get(&path).is_some(), "missing {path:?}");
        }
    }
}

// ---------------------------------------------------------------------------
// Tool metadata and argument validation
// ---------------------------------------------------------------------------

#[test]
fn tools_expose_contract_metadata_and_affected_paths() {
    let read = ReadTool::new();
    assert_eq!(read.name(), "read");
    assert_eq!(read.definition().name, "read");
    assert_eq!(read.permission_action(), Some(PermissionAction::Read));
    assert!(read.is_read_only());
    assert_eq!(read.definition().parameters["type"], json!("object"));
    assert_eq!(read.definition().parameters["required"], json!(["path"]));
    assert!(read.definition().parameters["properties"]["path"].is_object());
    assert!(read.definition().parameters["properties"]["offset"].is_object());
    assert!(read.definition().parameters["properties"]["limit"].is_object());

    let write = WriteTool::new();
    assert_eq!(write.name(), "write");
    assert_eq!(write.definition().name, "write");
    assert_eq!(write.permission_action(), Some(PermissionAction::Edit));
    assert!(!write.is_read_only());
    assert_eq!(
        write.definition().parameters["required"],
        json!(["path", "content"])
    );

    let edit = EditTool::new();
    assert_eq!(edit.name(), "edit");
    assert_eq!(edit.definition().name, "edit");
    assert_eq!(edit.permission_action(), Some(PermissionAction::Edit));
    assert!(!edit.is_read_only());
    assert_eq!(
        edit.definition().parameters["required"],
        json!(["path", "old_string", "new_string"])
    );
    assert!(edit.definition().parameters["properties"]["replace_all"].is_object());

    let patch = ApplyPatchTool::new();
    assert_eq!(patch.name(), "apply_patch");
    assert_eq!(patch.definition().name, "apply_patch");
    assert_eq!(patch.permission_action(), Some(PermissionAction::Edit));
    assert!(!patch.is_read_only());
    assert_eq!(patch.definition().parameters["required"], json!(["patch"]));

    // `affected_paths` resolves absolute targets and resolves relative targets
    // against the process working directory (no ToolContext is available).
    let h = Harness::new(AgentMode::Build);
    let absolute = h.resolve("notes/absolute.txt");
    assert_eq!(
        write.affected_paths(&json!({"path": absolute.clone()})),
        vec![absolute.clone()]
    );
    assert_eq!(
        edit.affected_paths(&json!({"path": absolute.clone()})),
        vec![absolute.clone()]
    );
    let cwd = std::env::current_dir().expect("current dir");
    let relative_expected = resolve_path(&cwd, Path::new("notes/relative.txt"));
    assert_eq!(
        write.affected_paths(&json!({"path": "notes/relative.txt"})),
        vec![relative_expected.clone()]
    );
    assert_eq!(
        edit.affected_paths(&json!({"path": "notes/relative.txt"})),
        vec![relative_expected]
    );
    assert!(write.affected_paths(&json!({"path": 5})).is_empty());
    assert!(edit.affected_paths(&json!({})).is_empty());
}

#[test]
fn apply_patch_affected_paths_lists_every_touched_target() {
    let h = Harness::new(AgentMode::Build);
    let first = h.resolve("first.txt");
    let second = h.resolve("nested/second.txt");
    let absolute_patch = format!(
        "--- {}\n+++ {}\n@@ -1 +1 @@\n-old\n+new\n--- /dev/null\n+++ {}\n@@ -0,0 +1 @@\n+hello\n",
        first.display(),
        first.display(),
        second.display()
    );
    assert_eq!(
        ApplyPatchTool::new().affected_paths(&json!({"patch": absolute_patch})),
        vec![first, second]
    );

    let relative_patch = "--- a/relative.txt\n+++ b/relative.txt\n@@ -1 +1 @@\n-old\n+new\n";
    let cwd = std::env::current_dir().expect("current dir");
    let expected = resolve_path(&cwd, Path::new("relative.txt"));
    assert_eq!(
        ApplyPatchTool::new().affected_paths(&json!({"patch": relative_patch})),
        vec![expected]
    );
    assert!(ApplyPatchTool::new()
        .affected_paths(&json!({"patch": "garbage"}))
        .is_empty());
    assert!(ApplyPatchTool::new()
        .affected_paths(&json!({"patch": 7}))
        .is_empty());
}

#[tokio::test]
async fn tools_reject_malformed_arguments_with_invalid_arguments() {
    let h = Harness::new(AgentMode::Build);
    let read = ReadTool::new();
    for args in [
        json!({}),
        json!({"path": 7}),
        json!({"path": "a.txt", "offset": "two"}),
        json!({"path": "a.txt", "extra": true}),
    ] {
        let error = read
            .execute(args, &h.ctx)
            .await
            .expect_err("invalid read args");
        assert!(
            matches!(&error, ToolError::InvalidArguments(_)),
            "unexpected: {error:?}"
        );
        assert!(
            error.to_string().starts_with("Invalid arguments: "),
            "message: {error}"
        );
    }

    let write = WriteTool::new();
    for args in [
        json!({"path": "a.txt"}),
        json!({"path": "a.txt", "content": 1}),
        json!({"path": "a.txt", "content": "x", "extra": true}),
    ] {
        let error = write
            .execute(args, &h.ctx)
            .await
            .expect_err("invalid write args");
        assert!(
            matches!(&error, ToolError::InvalidArguments(_)),
            "unexpected: {error:?}"
        );
        assert!(error.to_string().starts_with("Invalid arguments: "));
    }

    let edit = EditTool::new();
    for args in [
        json!({"path": "a.txt", "old_string": "x"}),
        json!({"path": "a.txt", "old_string": "x", "new_string": "y", "replace_all": "yes"}),
        json!({"old_string": "x", "new_string": "y"}),
    ] {
        let error = edit
            .execute(args, &h.ctx)
            .await
            .expect_err("invalid edit args");
        assert!(
            matches!(&error, ToolError::InvalidArguments(_)),
            "unexpected: {error:?}"
        );
        assert!(error.to_string().starts_with("Invalid arguments: "));
    }

    let patch = ApplyPatchTool::new();
    for args in [
        json!({}),
        json!({"patch": 3}),
        json!({"patch": "x", "extra": true}),
    ] {
        let error = patch
            .execute(args, &h.ctx)
            .await
            .expect_err("invalid patch args");
        assert!(
            matches!(&error, ToolError::InvalidArguments(_)),
            "unexpected: {error:?}"
        );
        assert!(error.to_string().starts_with("Invalid arguments: "));
    }

    assert!(h.permissions.requests().is_empty());
    assert!(h.snapshots.calls().is_empty());
}

#[tokio::test]
async fn mutating_tools_reject_read_only_modes() {
    for mode in [AgentMode::Plan, AgentMode::Explore] {
        let h = Harness::new(mode);
        let original = "one\n";
        h.write_fixture("doc.txt", original);
        let path = h.resolve("doc.txt");
        h.tracker.record(&path, &hash_of(original.as_bytes()));
        let patch = "--- a/doc.txt\n+++ b/doc.txt\n@@ -1 +1 @@\n-one\n+two\n";

        let write_error = WriteTool::new()
            .execute(json!({"path": "doc.txt", "content": "two\n"}), &h.ctx)
            .await
            .expect_err("write in read-only mode");
        assert!(
            matches!(&write_error, ToolError::Unsupported(_)),
            "write error: {write_error:?}"
        );

        let edit_error = EditTool::new()
            .execute(
                json!({"path": "doc.txt", "old_string": "one", "new_string": "two"}),
                &h.ctx,
            )
            .await
            .expect_err("edit in read-only mode");
        assert!(
            matches!(&edit_error, ToolError::Unsupported(_)),
            "edit error: {edit_error:?}"
        );

        let patch_error = ApplyPatchTool::new()
            .execute(json!({"patch": patch}), &h.ctx)
            .await
            .expect_err("apply_patch in read-only mode");
        assert!(
            matches!(&patch_error, ToolError::Unsupported(_)),
            "patch error: {patch_error:?}"
        );

        assert!(h.permissions.requests().is_empty());
        assert!(h.snapshots.calls().is_empty());
        assert_eq!(h.read_fixture("doc.txt"), original);
    }
}

// ---------------------------------------------------------------------------
// 2. read
// ---------------------------------------------------------------------------

#[tokio::test]
async fn read_numbers_lines_and_records_tracker_hash() {
    let h = Harness::new(AgentMode::Build);
    let path = h.write_fixture("notes/hello.txt", "alpha\nbeta\ngamma\n");
    let output = ReadTool::new()
        .execute(json!({"path": "notes/hello.txt"}), &h.ctx)
        .await
        .expect("read succeeds");
    assert_eq!(output.content, "1: alpha\n2: beta\n3: gamma\n");
    assert!(!output.truncated);
    assert!(output.diff.is_none());
    assert_eq!(output.metadata["total_lines"], json!(3));
    assert_eq!(output.metadata["lines_returned"], json!(3));

    let record = h.tracker.get(&path).expect("tracker record after read");
    assert_eq!(record.hash, hash_of(b"alpha\nbeta\ngamma\n"));
    assert_eq!(record.path, path);

    assert_eq!(
        h.permissions.requests(),
        vec![(PermissionAction::Read, normalize_path(&path))]
    );
    assert!(h.snapshots.calls().is_empty());
}

#[tokio::test]
async fn read_applies_offset_and_limit() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("lines.txt", "one\ntwo\nthree\nfour\nfive\n");
    let read = ReadTool::new();

    let page = read
        .execute(
            json!({"path": "lines.txt", "offset": 2, "limit": 2}),
            &h.ctx,
        )
        .await
        .expect("paged read");
    assert_eq!(page.content, "2: two\n3: three\n");
    assert!(page.truncated, "more lines follow the page");
    assert_eq!(page.metadata["lines_returned"], json!(2));

    let tail = read
        .execute(json!({"path": "lines.txt", "offset": 4}), &h.ctx)
        .await
        .expect("tail read");
    assert_eq!(tail.content, "4: four\n5: five\n");
    assert!(!tail.truncated);

    let beyond = read
        .execute(json!({"path": "lines.txt", "offset": 50}), &h.ctx)
        .await
        .expect("offset past end");
    assert_eq!(beyond.content, "");
    assert!(!beyond.truncated);

    for args in [
        json!({"path": "lines.txt", "offset": 0}),
        json!({"path": "lines.txt", "limit": 0}),
    ] {
        let error = read
            .execute(args, &h.ctx)
            .await
            .expect_err("zero offset/limit is invalid input");
        let message = expect_invalid_input(error);
        assert!(message.contains("positive integer"), "message: {message}");
    }
}

#[tokio::test]
async fn read_defaults_to_2000_lines() {
    let h = Harness::new(AgentMode::Build);
    let mut body = String::new();
    for number in 1..=2005 {
        body.push_str(&format!("line {number}\n"));
    }
    h.write_fixture("large.txt", body);
    let output = ReadTool::new()
        .execute(json!({"path": "large.txt"}), &h.ctx)
        .await
        .expect("default read");
    let returned: Vec<&str> = output.content.lines().collect();
    assert_eq!(DEFAULT_READ_LIMIT, 2000);
    assert_eq!(returned.len(), DEFAULT_READ_LIMIT);
    assert_eq!(returned.first().copied(), Some("1: line 1"));
    assert_eq!(returned.last().copied(), Some("2000: line 2000"));
    assert!(output.truncated);
    assert_eq!(output.metadata["total_lines"], json!(2005));
    assert_eq!(output.metadata["lines_returned"], json!(2000));
}

#[tokio::test]
async fn read_rejects_binary_and_non_utf8_files() {
    let h = Harness::new(AgentMode::Build);
    let nul_path = h.write_fixture("binary.bin", b"abc\0def");
    let invalid_path = h.write_fixture("invalid.txt", [0xff, 0xfe, 0xfd]);
    let read = ReadTool::new();

    let error = read
        .execute(json!({"path": "binary.bin"}), &h.ctx)
        .await
        .expect_err("NUL byte rejected");
    let message = expect_invalid_input(error);
    assert!(message.contains("binary"), "message: {message}");
    assert!(h.tracker.get(&nul_path).is_none());

    let error = read
        .execute(json!({"path": "invalid.txt"}), &h.ctx)
        .await
        .expect_err("invalid UTF-8 rejected");
    let message = expect_invalid_input(error);
    assert!(message.contains("UTF-8"), "message: {message}");
    assert!(h.tracker.get(&invalid_path).is_none());
}

#[tokio::test]
async fn read_reports_missing_files_and_enforces_permission() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("secret.txt", "classified\n");
    let read = ReadTool::new();

    let error = read
        .execute(json!({"path": "missing.txt"}), &h.ctx)
        .await
        .expect_err("missing file");
    match error {
        ToolError::NotFound(target) => {
            assert!(target.ends_with("missing.txt"), "target: {target}");
        }
        other => panic!("expected ToolError::NotFound, got {other:?}"),
    }

    h.permissions.deny_target_containing("secret.txt");
    let secret_path = h.resolve("secret.txt");
    let error = read
        .execute(json!({"path": "secret.txt"}), &h.ctx)
        .await
        .expect_err("denied read");
    assert_eq!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Read,
            target: normalize_path(&secret_path),
        }
    );
    assert!(h.tracker.get(&secret_path).is_none());
    let requests = h.permissions.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests
        .iter()
        .all(|(action, _)| *action == PermissionAction::Read));
}

#[tokio::test]
async fn read_publishes_lsp_diagnostics_after_success() {
    let mut h = Harness::new(AgentMode::Build);
    let lsp = h.enable_lsp();
    let path = h.write_fixture("src/main.rs", "fn main() {}\n");
    let output = read_file(&h, "src/main.rs").await;
    assert_eq!(output.content, "1: fn main() {}\n");
    assert_eq!(lsp.calls(), vec![path.clone()]);

    let events = h.drain_events();
    let diagnostics = diagnostics_events(&events);
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].0, normalize_path(&path));
    assert_eq!(diagnostics[0].1, lsp.expected_diagnostics());
}

// ---------------------------------------------------------------------------
// 3. write
// ---------------------------------------------------------------------------

#[tokio::test]
async fn write_creates_parents_new_file_diff_and_tracker() {
    let h = Harness::new(AgentMode::Build);
    let target = h.resolve("nested/deep/created.txt");
    let output = WriteTool::new()
        .execute(
            json!({"path": "nested/deep/created.txt", "content": "hello\nworld\n"}),
            &h.ctx,
        )
        .await
        .expect("write creates file");

    assert_eq!(h.read_fixture("nested/deep/created.txt"), "hello\nworld\n");
    let snapshot_calls = h.snapshots.calls();
    assert_eq!(snapshot_calls.len(), 1);
    assert_eq!(snapshot_calls[0].session_id, h.ctx.session_id);
    assert_eq!(snapshot_calls[0].message_id, h.ctx.message_id);
    assert_eq!(snapshot_calls[0].paths, vec![target.clone()]);
    assert_eq!(
        snapshot_calls[0].observed,
        vec![None],
        "snapshot must be taken before the new file exists"
    );

    let diff = output.diff.expect("diff present");
    assert!(diff.contains("--- /dev/null"), "diff: {diff}");
    assert!(
        diff.contains("+++ b/nested/deep/created.txt"),
        "diff: {diff}"
    );
    assert!(diff.contains("+hello"), "diff: {diff}");
    assert!(diff.contains("+world"), "diff: {diff}");
    assert!(
        output.content.contains("Created"),
        "content: {}",
        output.content
    );
    assert!(!output.truncated);
    assert_eq!(output.metadata["created"], json!(true));
    assert_eq!(output.metadata["bytes"], json!(12));

    let record = h.tracker.get(&target).expect("tracker updated");
    assert_eq!(record.hash, hash_of(b"hello\nworld\n"));
    assert_eq!(
        h.permissions.requests(),
        vec![(PermissionAction::Edit, normalize_path(&target))]
    );
}

#[tokio::test]
async fn write_overwrites_existing_file_and_returns_diff() {
    let h = Harness::new(AgentMode::Build);
    let target = h.write_fixture("existing.txt", "one\ntwo\n");
    let output = WriteTool::new()
        .execute(
            json!({"path": "existing.txt", "content": "one\nthree\n"}),
            &h.ctx,
        )
        .await
        .expect("existing file without tracker record proceeds");
    assert_eq!(h.read_fixture("existing.txt"), "one\nthree\n");

    let diff = output.diff.expect("diff present");
    assert!(diff.contains("--- a/existing.txt"), "diff: {diff}");
    assert!(diff.contains("+++ b/existing.txt"), "diff: {diff}");
    assert!(diff.contains("-two"), "diff: {diff}");
    assert!(diff.contains("+three"), "diff: {diff}");
    assert!(
        output.content.contains("Wrote"),
        "content: {}",
        output.content
    );
    assert_eq!(output.metadata["created"], json!(false));

    let snapshot_calls = h.snapshots.calls();
    assert_eq!(snapshot_calls.len(), 1);
    assert_eq!(
        snapshot_calls[0].observed,
        vec![Some(b"one\ntwo\n".to_vec())]
    );
    assert_eq!(
        h.tracker.get(&target).expect("tracker updated").hash,
        hash_of(b"one\nthree\n")
    );

    // Once the tracker holds the current hash, a subsequent overwrite is allowed.
    WriteTool::new()
        .execute(
            json!({"path": "existing.txt", "content": "one\nfour\n"}),
            &h.ctx,
        )
        .await
        .expect("overwrite with matching tracker hash");
    assert_eq!(h.read_fixture("existing.txt"), "one\nfour\n");
    let snapshot_calls = h.snapshots.calls();
    assert_eq!(snapshot_calls.len(), 2);
    assert_eq!(
        snapshot_calls[1].observed,
        vec![Some(b"one\nthree\n".to_vec())]
    );
    assert_eq!(
        h.tracker.get(&target).expect("tracker updated again").hash,
        hash_of(b"one\nfour\n")
    );
}

#[tokio::test]
async fn write_rejects_stale_file_without_overwriting() {
    let h = Harness::new(AgentMode::Build);
    let target = h.write_fixture("stale.txt", "original\n");
    h.tracker.record(&target, &hash_of(b"original\n"));
    h.write_fixture("stale.txt", "changed elsewhere\n");

    let error = WriteTool::new()
        .execute(
            json!({"path": "stale.txt", "content": "replacement\n"}),
            &h.ctx,
        )
        .await
        .expect_err("stale write rejected");
    assert!(
        matches!(&error, ToolError::StaleFile(_)),
        "unexpected: {error:?}"
    );
    assert_eq!(h.read_fixture("stale.txt"), "changed elsewhere\n");
    assert_eq!(
        h.tracker.get(&target).expect("record kept").hash,
        hash_of(b"original\n")
    );
    // The snapshot is taken before the freshness check, per the write flow.
    assert_eq!(h.snapshots.calls().len(), 1);
}

#[tokio::test]
async fn write_denied_permission_writes_nothing() {
    let h = Harness::new(AgentMode::Build);
    h.permissions.deny_target_containing("denied.txt");
    let target = h.resolve("denied.txt");
    let error = WriteTool::new()
        .execute(
            json!({"path": "denied.txt", "content": "should not exist\n"}),
            &h.ctx,
        )
        .await
        .expect_err("denied write");
    assert_eq!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Edit,
            target: normalize_path(&target),
        }
    );
    assert!(!h.exists("denied.txt"));
    assert!(h.snapshots.calls().is_empty());
    assert!(h.tracker.get(&target).is_none());
}

#[tokio::test]
async fn write_snapshot_failure_aborts_before_writing() {
    let h = Harness::new(AgentMode::Build);
    h.snapshots.fail_next();
    let error = WriteTool::new()
        .execute(json!({"path": "aborted.txt", "content": "nope\n"}), &h.ctx)
        .await
        .expect_err("snapshot failure aborts the write");
    assert!(
        matches!(&error, ToolError::Snapshot(_)),
        "unexpected: {error:?}"
    );
    assert!(!h.exists("aborted.txt"));
    assert_eq!(h.snapshots.calls().len(), 1);
}

// ---------------------------------------------------------------------------
// 4. edit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn edit_exact_replacement_returns_diff_and_updates_tracker() {
    let h = Harness::new(AgentMode::Build);
    let path = h.write_fixture("notes.txt", "alpha\nbeta\ngamma\n");
    read_file(&h, "notes.txt").await;
    let output = EditTool::new()
        .execute(
            json!({"path": "notes.txt", "old_string": "beta", "new_string": "BETA"}),
            &h.ctx,
        )
        .await
        .expect("exact edit");
    assert_eq!(h.read_fixture("notes.txt"), "alpha\nBETA\ngamma\n");

    let diff = output.diff.expect("diff present");
    assert!(diff.contains("--- a/notes.txt"), "diff: {diff}");
    assert!(diff.contains("+++ b/notes.txt"), "diff: {diff}");
    assert!(diff.contains("-beta"), "diff: {diff}");
    assert!(diff.contains("+BETA"), "diff: {diff}");
    assert!(
        output.content.contains("1 replacement"),
        "content: {}",
        output.content
    );
    assert_eq!(output.metadata["replacements"], json!(1));
    assert!(!output.truncated);

    let record = h.tracker.get(&path).expect("tracker updated");
    assert_eq!(record.hash, hash_of(b"alpha\nBETA\ngamma\n"));

    let snapshot_calls = h.snapshots.calls();
    assert_eq!(snapshot_calls.len(), 1);
    assert_eq!(snapshot_calls[0].paths, vec![path.clone()]);
    assert_eq!(
        snapshot_calls[0].observed,
        vec![Some(b"alpha\nbeta\ngamma\n".to_vec())]
    );
    let requests = h.permissions.requests();
    assert!(requests.contains(&(PermissionAction::Edit, normalize_path(&path))));
}

#[tokio::test]
async fn edit_line_trimmed_fallback_ignores_surrounding_whitespace() {
    let h = Harness::new(AgentMode::Build);
    let original = "fn main() {\n    let value = 1;   \n    println!(\"{}\", value);\n}\n";
    h.write_fixture("main.rs", original);
    read_file(&h, "main.rs").await;

    let old_string = "  let value = 1;\n  println!(\"{}\", value);";
    let new_string = "    let value = 2;\n    println!(\"value = {}\", value);";
    let output = EditTool::new()
        .execute(
            json!({"path": "main.rs", "old_string": old_string, "new_string": new_string}),
            &h.ctx,
        )
        .await
        .expect("line-trimmed edit");
    assert_eq!(
        h.read_fixture("main.rs"),
        "fn main() {\n    let value = 2;\n    println!(\"value = {}\", value);\n}\n"
    );
    assert!(
        output.diff.expect("diff present").contains("let value = 2"),
        "diff should show the replacement"
    );
    assert_eq!(output.metadata["replacements"], json!(1));
}

#[tokio::test]
async fn edit_line_trimmed_fallback_normalizes_typographic_variants() {
    let h = Harness::new(AgentMode::Build);
    let original = "let greeting = \u{201C}hello \u{2014} world\u{201D};\nlet\u{00A0}count = 1;\n";
    h.write_fixture("prose.txt", original);
    read_file(&h, "prose.txt").await;

    let old_string = "let greeting = \"hello - world\";\nlet count = 1;";
    let new_string = "let greeting = \"hi - world\";\nlet count = 2;";
    EditTool::new()
        .execute(
            json!({"path": "prose.txt", "old_string": old_string, "new_string": new_string}),
            &h.ctx,
        )
        .await
        .expect("typographic line-trimmed edit");
    assert_eq!(
        h.read_fixture("prose.txt"),
        "let greeting = \"hi - world\";\nlet count = 2;\n"
    );
}

#[tokio::test]
async fn edit_block_anchor_fuzzy_fallback_matches_similar_block() {
    let h = Harness::new(AgentMode::Build);
    let original = "fn greet() {\n    let name = \"world\";\n    println!(\"hello {}\", name);\n    done();\n}\n";
    h.write_fixture("greet.rs", original);
    read_file(&h, "greet.rs").await;

    let old_string =
        "fn greet() {\n    let name = \"there\";\n    println!(\"hi {}\", name);\n    done();\n}";
    let new_string =
        "fn greet() {\n    let name = \"there\";\n    println!(\"hi {}\", name);\n    finish();\n}";
    let output = EditTool::new()
        .execute(
            json!({"path": "greet.rs", "old_string": old_string, "new_string": new_string}),
            &h.ctx,
        )
        .await
        .expect("block-anchor fuzzy edit");
    assert_eq!(
        h.read_fixture("greet.rs"),
        "fn greet() {\n    let name = \"there\";\n    println!(\"hi {}\", name);\n    finish();\n}\n"
    );
    assert!(output
        .diff
        .expect("diff present")
        .contains("+    finish();"));
    assert_eq!(output.metadata["replacements"], json!(1));
}

#[tokio::test]
async fn edit_block_anchor_rejects_insufficiently_similar_block() {
    let h = Harness::new(AgentMode::Build);
    let original = "fn greet() {\n    let name = \"world\";\n    println!(\"hello {}\", name);\n    done();\n}\n";
    let path = h.write_fixture("greet.rs", original);
    read_file(&h, "greet.rs").await;

    let old_string = "fn greet() {\n    zzzzzzzzzz();\n    yyyyyyyyyy();\n    xxxxxxxxxx();\n}";
    let new_string =
        "fn greet() {\n    zzzzzzzzzz();\n    yyyyyyyyyy();\n    xxxxxxxxxx();\n    extra();\n}";
    let error = EditTool::new()
        .execute(
            json!({"path": "greet.rs", "old_string": old_string, "new_string": new_string}),
            &h.ctx,
        )
        .await
        .expect_err("dissimilar block is not accepted");
    let message = expect_invalid_input(error);
    assert!(
        message.contains("Could not find old_string"),
        "message: {message}"
    );
    assert_eq!(h.read_fixture("greet.rs"), original);
    assert!(h.snapshots.calls().is_empty());
    assert_eq!(
        h.tracker.get(&path).expect("tracker unchanged").hash,
        hash_of(original.as_bytes())
    );
}

#[tokio::test]
async fn edit_ambiguous_exact_match_is_rejected_without_changes() {
    let h = Harness::new(AgentMode::Build);
    let original = "same\nsame\nother\n";
    let path = h.write_fixture("dupe.txt", original);
    read_file(&h, "dupe.txt").await;

    let error = EditTool::new()
        .execute(
            json!({"path": "dupe.txt", "old_string": "same", "new_string": "changed"}),
            &h.ctx,
        )
        .await
        .expect_err("ambiguous exact edit rejected");
    let message = expect_invalid_input(error);
    assert!(message.contains("2 matches"), "message: {message}");
    assert_eq!(h.read_fixture("dupe.txt"), original);
    assert!(h.snapshots.calls().is_empty());
    assert_eq!(
        h.tracker.get(&path).expect("tracker unchanged").hash,
        hash_of(original.as_bytes())
    );
}

#[tokio::test]
async fn edit_line_trimmed_ambiguity_is_rejected_without_falling_through() {
    let h = Harness::new(AgentMode::Build);
    let original = "    alpha();\n    beta();\n  alpha();\n  beta();\n";
    let path = h.write_fixture("trim.txt", original);
    read_file(&h, "trim.txt").await;

    let error = EditTool::new()
        .execute(
            json!({"path": "trim.txt", "old_string": "alpha();\nbeta();", "new_string": "gamma();\ndelta();"}),
            &h.ctx,
        )
        .await
        .expect_err("line-trimmed ambiguity rejected");
    let message = expect_invalid_input(error);
    assert!(message.contains("2 matches"), "message: {message}");
    assert_eq!(h.read_fixture("trim.txt"), original);
    assert!(h.snapshots.calls().is_empty());
    assert_eq!(
        h.tracker.get(&path).expect("tracker unchanged").hash,
        hash_of(original.as_bytes())
    );
}

#[tokio::test]
async fn edit_stops_at_first_tier_with_candidates() {
    let h = Harness::new(AgentMode::Build);
    let original = "let x = 1;\nlet y = 2;\n    let x = 1;\n    let y = 2;\n";
    h.write_fixture("tiers.txt", original);
    read_file(&h, "tiers.txt").await;

    let output = EditTool::new()
        .execute(
            json!({
                "path": "tiers.txt",
                "old_string": "let x = 1;\nlet y = 2;",
                "new_string": "let x = 9;\nlet y = 8;"
            }),
            &h.ctx,
        )
        .await
        .expect("exact tier wins");
    assert_eq!(
        h.read_fixture("tiers.txt"),
        "let x = 9;\nlet y = 8;\n    let x = 1;\n    let y = 2;\n"
    );
    assert_eq!(output.metadata["replacements"], json!(1));
}

#[tokio::test]
async fn edit_replace_all_replaces_every_match_in_the_winning_tier() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("exact.txt", "foo bar foo\nfoo\n");
    read_file(&h, "exact.txt").await;
    let exact = EditTool::new()
        .execute(
            json!({"path": "exact.txt", "old_string": "foo", "new_string": "baz", "replace_all": true}),
            &h.ctx,
        )
        .await
        .expect("replace_all exact");
    assert_eq!(h.read_fixture("exact.txt"), "baz bar baz\nbaz\n");
    assert_eq!(exact.metadata["replacements"], json!(3));
    assert!(
        exact.content.contains("3 replacements"),
        "content: {}",
        exact.content
    );

    h.write_fixture(
        "trimmed.txt",
        "    first();\n    second();\nfirst();\nsecond();\n",
    );
    read_file(&h, "trimmed.txt").await;
    let trimmed = EditTool::new()
        .execute(
            json!({
                "path": "trimmed.txt",
                "old_string": "  first();\n  second();",
                "new_string": "  updated_first();\n  updated_second();",
                "replace_all": true
            }),
            &h.ctx,
        )
        .await
        .expect("replace_all line-trimmed");
    assert_eq!(
        h.read_fixture("trimmed.txt"),
        "  updated_first();\n  updated_second();\n  updated_first();\n  updated_second();\n"
    );
    assert_eq!(trimmed.metadata["replacements"], json!(2));
}

#[tokio::test]
async fn edit_requires_prior_read() {
    let h = Harness::new(AgentMode::Build);
    let original = "alpha\n";
    let path = h.write_fixture("unread.txt", original);
    let error = EditTool::new()
        .execute(
            json!({"path": "unread.txt", "old_string": "alpha", "new_string": "beta"}),
            &h.ctx,
        )
        .await
        .expect_err("edit without read");
    assert!(
        matches!(&error, ToolError::ReadRequired(_)),
        "unexpected: {error:?}"
    );
    assert_eq!(h.read_fixture("unread.txt"), original);
    assert!(h.snapshots.calls().is_empty());
    assert!(h.tracker.get(&path).is_none());
}

#[tokio::test]
async fn edit_rejects_stale_file() {
    let h = Harness::new(AgentMode::Build);
    let path = h.write_fixture("stale.txt", "alpha\n");
    read_file(&h, "stale.txt").await;
    h.write_fixture("stale.txt", "changed elsewhere\n");

    let error = EditTool::new()
        .execute(
            json!({"path": "stale.txt", "old_string": "alpha", "new_string": "beta"}),
            &h.ctx,
        )
        .await
        .expect_err("stale edit rejected");
    assert!(
        matches!(&error, ToolError::StaleFile(_)),
        "unexpected: {error:?}"
    );
    assert_eq!(h.read_fixture("stale.txt"), "changed elsewhere\n");
    assert!(h.snapshots.calls().is_empty());
    assert_eq!(
        h.tracker.get(&path).expect("record kept").hash,
        hash_of(b"alpha\n")
    );
}

#[tokio::test]
async fn edit_rejects_noop_empty_old_string_and_missing_match() {
    let h = Harness::new(AgentMode::Build);
    let original = "alpha\nbeta\n";
    let path = h.write_fixture("doc.txt", original);
    read_file(&h, "doc.txt").await;
    let edit = EditTool::new();

    let identical = edit
        .execute(
            json!({"path": "doc.txt", "old_string": "alpha", "new_string": "alpha"}),
            &h.ctx,
        )
        .await
        .expect_err("identical strings rejected");
    assert!(expect_invalid_input(identical).contains("identical"));

    let empty = edit
        .execute(
            json!({"path": "doc.txt", "old_string": "", "new_string": "gamma"}),
            &h.ctx,
        )
        .await
        .expect_err("empty old_string rejected");
    assert!(expect_invalid_input(empty).contains("must not be empty"));

    let missing = edit
        .execute(
            json!({"path": "doc.txt", "old_string": "does not exist", "new_string": "gamma"}),
            &h.ctx,
        )
        .await
        .expect_err("missing old_string rejected");
    assert!(expect_invalid_input(missing).contains("Could not find old_string"));

    let not_found = edit
        .execute(
            json!({"path": "ghost.txt", "old_string": "alpha", "new_string": "beta"}),
            &h.ctx,
        )
        .await
        .expect_err("missing file rejected");
    assert!(
        matches!(&not_found, ToolError::NotFound(_)),
        "unexpected: {not_found:?}"
    );

    assert_eq!(h.read_fixture("doc.txt"), original);
    assert!(h.snapshots.calls().is_empty());
    assert_eq!(
        h.tracker.get(&path).expect("tracker unchanged").hash,
        hash_of(original.as_bytes())
    );
}

#[tokio::test]
async fn edit_preserves_crlf_and_lf_line_endings() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("crlf.txt", "first\r\nsecond\r\nthird\r\n");
    let read_output = read_file(&h, "crlf.txt").await;
    assert_eq!(read_output.content, "1: first\n2: second\n3: third\n");
    let output = EditTool::new()
        .execute(
            json!({"path": "crlf.txt", "old_string": "second\nthird", "new_string": "second\nchanged\nthird"}),
            &h.ctx,
        )
        .await
        .expect("crlf edit");
    assert_eq!(
        h.read_fixture_bytes("crlf.txt"),
        b"first\r\nsecond\r\nchanged\r\nthird\r\n"
    );
    assert!(output.diff.expect("diff present").contains("+changed"));

    // A CRLF new_string written into an LF file is normalized to LF.
    h.write_fixture("lf.txt", "one\ntwo\nthree\n");
    read_file(&h, "lf.txt").await;
    EditTool::new()
        .execute(
            json!({"path": "lf.txt", "old_string": "two", "new_string": "two_a\r\ntwo_b"}),
            &h.ctx,
        )
        .await
        .expect("lf edit");
    assert_eq!(
        h.read_fixture_bytes("lf.txt"),
        b"one\ntwo_a\ntwo_b\nthree\n"
    );

    // An old_string that includes the trailing newline replaces it once, keeping LF.
    h.write_fixture("tail.txt", "a\nb\n");
    read_file(&h, "tail.txt").await;
    EditTool::new()
        .execute(
            json!({"path": "tail.txt", "old_string": "b\n", "new_string": "c\n"}),
            &h.ctx,
        )
        .await
        .expect("trailing newline edit");
    assert_eq!(h.read_fixture_bytes("tail.txt"), b"a\nc\n");
}

#[tokio::test]
async fn edit_publishes_lsp_diagnostics_event() {
    let mut h = Harness::new(AgentMode::Build);
    let lsp = h.enable_lsp();
    let path = h.write_fixture("src/lib.rs", "pub fn value() -> i32 { 1 }\n");
    read_file(&h, "src/lib.rs").await;
    let read_events = h.drain_events();
    assert_eq!(diagnostics_events(&read_events).len(), 1);

    let output = EditTool::new()
        .execute(
            json!({"path": "src/lib.rs", "old_string": "1", "new_string": "2"}),
            &h.ctx,
        )
        .await
        .expect("edit with lsp");
    assert_eq!(
        h.read_fixture("src/lib.rs"),
        "pub fn value() -> i32 { 2 }\n"
    );
    assert!(output
        .diff
        .expect("diff present")
        .contains("+pub fn value() -> i32 { 2 }"));
    assert_eq!(lsp.calls(), vec![path.clone(), path.clone()]);

    let events = h.drain_events();
    let diagnostics = diagnostics_events(&events);
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].0, normalize_path(&path));
    assert_eq!(diagnostics[0].1, lsp.expected_diagnostics());

    let snapshot_calls = h.snapshots.calls();
    assert_eq!(snapshot_calls.len(), 1);
    assert_eq!(
        snapshot_calls[0].observed,
        vec![Some(b"pub fn value() -> i32 { 1 }\n".to_vec())]
    );
}

// ---------------------------------------------------------------------------
// 5. apply_patch
// ---------------------------------------------------------------------------

const MULTI_FILE_PATCH: &str = r#"--- a/modify.txt
+++ b/modify.txt
@@ -1,3 +1,3 @@
 one
-two
+TWO
 three
--- /dev/null
+++ b/nested/create.txt
@@ -0,0 +1,2 @@
+hello
+world
--- a/delete.txt
+++ /dev/null
@@ -1,2 +0,0 @@
-old
-data
"#;

#[tokio::test]
async fn apply_patch_modifies_creates_and_deletes_in_one_patch() {
    let mut h = Harness::new(AgentMode::Build);
    let lsp = h.enable_lsp();
    let modify = h.write_fixture("modify.txt", "one\ntwo\nthree\n");
    let delete = h.write_fixture("delete.txt", "old\ndata\n");
    h.write_fixture("keep.txt", "keep\n");
    h.tracker.record(&delete, "stale-hash-from-earlier-read");
    let create = h.resolve("nested/create.txt");

    let output = ApplyPatchTool::new()
        .execute(json!({"patch": MULTI_FILE_PATCH}), &h.ctx)
        .await
        .expect("apply patch");

    assert_eq!(h.read_fixture("modify.txt"), "one\nTWO\nthree\n");
    assert_eq!(h.read_fixture("nested/create.txt"), "hello\nworld\n");
    assert!(!h.exists("delete.txt"));
    assert_eq!(h.read_fixture("keep.txt"), "keep\n");

    let expected_paths = vec![modify.clone(), create.clone(), delete.clone()];
    let requests = h.permissions.requests();
    assert_eq!(
        requests,
        expected_paths
            .iter()
            .map(|path| (PermissionAction::Edit, normalize_path(path)))
            .collect::<Vec<_>>()
    );

    let snapshot_calls = h.snapshots.calls();
    assert_eq!(
        snapshot_calls.len(),
        1,
        "one snapshot call covering all paths"
    );
    assert_eq!(snapshot_calls[0].session_id, h.ctx.session_id);
    assert_eq!(snapshot_calls[0].message_id, h.ctx.message_id);
    assert_eq!(snapshot_calls[0].paths, expected_paths);
    assert_eq!(
        snapshot_calls[0].observed,
        vec![
            Some(b"one\ntwo\nthree\n".to_vec()),
            None,
            Some(b"old\ndata\n".to_vec()),
        ]
    );

    assert_eq!(
        h.tracker.get(&modify).expect("modify recorded").hash,
        hash_of(b"one\nTWO\nthree\n")
    );
    assert_eq!(
        h.tracker.get(&create).expect("create recorded").hash,
        hash_of(b"hello\nworld\n")
    );
    assert!(h.tracker.get(&delete).is_none(), "deleted path invalidated");

    let diff = output.diff.expect("diff present");
    for needle in [
        "--- a/modify.txt",
        "+++ b/modify.txt",
        "-two",
        "+TWO",
        "--- /dev/null",
        "+++ b/nested/create.txt",
        "+hello",
        "--- a/delete.txt",
        "+++ /dev/null",
        "-old",
    ] {
        assert!(diff.contains(needle), "diff missing {needle:?}:\n{diff}");
    }
    assert!(
        output.content.contains("3 files"),
        "content: {}",
        output.content
    );
    assert!(!output.truncated);
    assert_eq!(
        output.metadata["files"],
        json!([
            normalize_path(&modify),
            normalize_path(&create),
            normalize_path(&delete),
        ])
    );
    assert_eq!(output.metadata["created"], json!([normalize_path(&create)]));
    assert_eq!(
        output.metadata["modified"],
        json!([normalize_path(&modify)])
    );
    assert_eq!(output.metadata["deleted"], json!([normalize_path(&delete)]));

    assert_eq!(lsp.calls(), expected_paths);
    let events = h.drain_events();
    let diagnostics = diagnostics_events(&events);
    assert_eq!(diagnostics.len(), 3);
    for (index, (path, found)) in diagnostics.iter().enumerate() {
        assert_eq!(path, &normalize_path(&expected_paths[index]));
        assert_eq!(found, &lsp.expected_diagnostics());
    }
}

#[tokio::test]
async fn apply_patch_bad_hunk_leaves_every_file_byte_identical() {
    let mut h = Harness::new(AgentMode::Build);
    let lsp = h.enable_lsp();
    h.write_fixture("a.txt", "alpha\nbeta\n");
    h.write_fixture("b.txt", "one\ntwo\n");
    h.write_fixture("gone.txt", "gone\n");
    h.tracker.record(&h.resolve("a.txt"), "a-hash-from-read");
    let before_a = h.read_fixture_bytes("a.txt");
    let before_b = h.read_fixture_bytes("b.txt");
    let before_gone = h.read_fixture_bytes("gone.txt");

    let patch = r#"--- a/a.txt
+++ b/a.txt
@@ -1,2 +1,2 @@
 alpha
-beta
+BETA
--- /dev/null
+++ b/new.txt
@@ -0,0 +1 @@
+created
--- a/gone.txt
+++ /dev/null
@@ -1 +0,0 @@
-gone
--- a/b.txt
+++ b/b.txt
@@ -1,2 +1,2 @@
 one
-WRONG
+changed
"#;
    let error = ApplyPatchTool::new()
        .execute(json!({"patch": patch}), &h.ctx)
        .await
        .expect_err("bad hunk rejected");
    let message = expect_invalid_input(error);
    assert!(message.contains("b.txt"), "message: {message}");
    assert!(message.contains("does not match"), "message: {message}");

    assert_eq!(h.read_fixture_bytes("a.txt"), before_a);
    assert_eq!(h.read_fixture_bytes("b.txt"), before_b);
    assert_eq!(h.read_fixture_bytes("gone.txt"), before_gone);
    assert!(!h.exists("new.txt"));
    assert!(h.snapshots.calls().is_empty());
    assert!(lsp.calls().is_empty());
    assert_eq!(
        h.tracker
            .get(&h.resolve("a.txt"))
            .expect("tracker unchanged")
            .hash,
        "a-hash-from-read"
    );
    assert_eq!(
        h.permissions.requests().len(),
        4,
        "every touched path is still authorized"
    );
}

#[tokio::test]
async fn apply_patch_denied_permission_aborts_without_changes() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("allowed.txt", "a\n");
    h.write_fixture("denied.txt", "b\n");
    h.permissions.deny_target_containing("denied.txt");
    let patch = r#"--- a/allowed.txt
+++ b/allowed.txt
@@ -1 +1 @@
-a
+changed
--- a/denied.txt
+++ b/denied.txt
@@ -1 +1 @@
-b
+changed
"#;
    let error = ApplyPatchTool::new()
        .execute(json!({"patch": patch}), &h.ctx)
        .await
        .expect_err("denied patch");
    let denied_path = h.resolve("denied.txt");
    assert_eq!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Edit,
            target: normalize_path(&denied_path),
        }
    );
    assert_eq!(h.permissions.requests().len(), 2);
    assert_eq!(h.read_fixture("allowed.txt"), "a\n");
    assert_eq!(h.read_fixture("denied.txt"), "b\n");
    assert!(h.snapshots.calls().is_empty());
    assert!(h.tracker.get(&h.resolve("allowed.txt")).is_none());
    assert!(h.tracker.get(&denied_path).is_none());
}

#[tokio::test]
async fn apply_patch_rolls_back_when_a_later_write_fails() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("first.txt", "before\n");
    h.write_fixture("blocked", "i am a file\n");
    let patch = r#"--- a/first.txt
+++ b/first.txt
@@ -1 +1 @@
-before
+after
--- /dev/null
+++ b/blocked/child.txt
@@ -0,0 +1 @@
+never written
"#;
    let error = ApplyPatchTool::new()
        .execute(json!({"patch": patch}), &h.ctx)
        .await
        .expect_err("creation under a regular file fails");
    let message = match error {
        ToolError::Io(message) => message,
        other => panic!("expected ToolError::Io, got {other:?}"),
    };
    assert!(message.contains("blocked/child.txt"), "message: {message}");
    assert!(message.contains("restored"), "message: {message}");

    assert_eq!(h.read_fixture("first.txt"), "before\n");
    assert_eq!(h.read_fixture("blocked"), "i am a file\n");
    assert!(!h.root().join("blocked").is_dir());
    assert!(std::fs::metadata(h.root().join("blocked/child.txt")).is_err());
    let snapshot_calls = h.snapshots.calls();
    assert_eq!(snapshot_calls.len(), 1);
    assert_eq!(
        snapshot_calls[0].paths,
        vec![h.resolve("first.txt"), h.resolve("blocked/child.txt")]
    );
    assert!(h.tracker.get(&h.resolve("first.txt")).is_none());
    assert!(h.tracker.get(&h.resolve("blocked/child.txt")).is_none());
}

#[tokio::test]
async fn apply_patch_rejects_malformed_patches_and_renames() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("x.txt", "old\n");
    let patch = ApplyPatchTool::new();

    let syntax_cases = [
        String::new(),
        "this is not a patch".to_owned(),
        "--- a/x.txt\n@@ -1 +1 @@\n-old\n+new\n".to_owned(),
        "--- a/x.txt\n+++ b/x.txt\n@@ nonsense @@\n-old\n+new\n".to_owned(),
        "--- a/x.txt\n+++ b/x.txt\n@@ -1,3 +1,3 @@\n-old\n+new\n".to_owned(),
        "--- a/x.txt\n+++ b/x.txt\n".to_owned(),
    ];
    for case in &syntax_cases {
        let error = patch
            .execute(json!({"patch": case}), &h.ctx)
            .await
            .expect_err("malformed patch rejected");
        assert!(
            matches!(&error, ToolError::InvalidArguments(_)),
            "case {case:?} -> {error:?}"
        );
    }
    assert_eq!(h.read_fixture("x.txt"), "old\n");
    assert!(h.snapshots.calls().is_empty());
    assert!(
        h.permissions.requests().is_empty(),
        "syntax errors happen before permission requests"
    );

    let rename = "--- a/x.txt\n+++ b/y.txt\n@@ -1 +1 @@\n-old\n+new\n";
    let error = patch
        .execute(json!({"patch": rename}), &h.ctx)
        .await
        .expect_err("rename rejected");
    assert!(
        matches!(&error, ToolError::InvalidInput(_)),
        "unexpected: {error:?}"
    );

    let wrong_context = "--- a/x.txt\n+++ b/x.txt\n@@ -1 +1 @@\n-missing\n+new\n";
    let error = patch
        .execute(json!({"patch": wrong_context}), &h.ctx)
        .await
        .expect_err("context mismatch rejected");
    assert!(
        matches!(&error, ToolError::InvalidInput(_)),
        "unexpected: {error:?}"
    );

    let create_existing = "--- /dev/null\n+++ b/x.txt\n@@ -0,0 +1 @@\n+new\n";
    let error = patch
        .execute(json!({"patch": create_existing}), &h.ctx)
        .await
        .expect_err("creation over an existing file rejected");
    assert!(
        matches!(&error, ToolError::InvalidInput(_)),
        "unexpected: {error:?}"
    );

    let delete_missing = "--- a/ghost.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n";
    let error = patch
        .execute(json!({"patch": delete_missing}), &h.ctx)
        .await
        .expect_err("deletion of a missing file rejected");
    assert!(
        matches!(&error, ToolError::NotFound(_)),
        "unexpected: {error:?}"
    );

    h.write_fixture("x.txt", "old\nremaining\n");
    let partial_delete = "--- a/x.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n";
    let error = patch
        .execute(json!({"patch": partial_delete}), &h.ctx)
        .await
        .expect_err("partial deletion rejected");
    assert!(
        matches!(&error, ToolError::InvalidInput(_)),
        "unexpected: {error:?}"
    );
    assert_eq!(h.read_fixture("x.txt"), "old\nremaining\n");
    assert!(!h.exists("ghost.txt"));
    assert!(h.snapshots.calls().is_empty());
}

#[tokio::test]
async fn apply_patch_handles_empty_file_sections_and_plain_headers() {
    let h = Harness::new(AgentMode::Build);
    let patch = ApplyPatchTool::new();

    let create_empty = "--- /dev/null\n+++ b/empty_new.txt\n";
    let output = patch
        .execute(json!({"patch": create_empty}), &h.ctx)
        .await
        .expect("create empty file");
    assert!(h.exists("empty_new.txt"));
    assert!(h.read_fixture_bytes("empty_new.txt").is_empty());
    assert!(output
        .diff
        .expect("diff present")
        .contains("+++ b/empty_new.txt"));
    assert_eq!(
        h.tracker
            .get(&h.resolve("empty_new.txt"))
            .expect("empty hash")
            .hash,
        hash_of(b"")
    );

    let delete_empty = "--- a/empty_new.txt\n+++ /dev/null\n";
    let output = patch
        .execute(json!({"patch": delete_empty}), &h.ctx)
        .await
        .expect("delete empty file");
    assert!(!h.exists("empty_new.txt"));
    assert!(output
        .diff
        .expect("diff present")
        .contains("--- a/empty_new.txt"));
    assert!(h.tracker.get(&h.resolve("empty_new.txt")).is_none());

    // Plain (unprefixed) paths, omitted hunk counts and git preamble lines.
    h.write_fixture("plain.txt", "old\n");
    let plain = "diff --git a/plain.txt b/plain.txt\nindex 1234567..89abcde 100644\n--- plain.txt\t2026-01-01 00:00:00\n+++ plain.txt\t2026-01-01 00:00:00\n@@ -1 +1 @@ fn main()\n-old\n+new\n";
    patch
        .execute(json!({"patch": plain}), &h.ctx)
        .await
        .expect("plain headers and omitted counts");
    assert_eq!(h.read_fixture("plain.txt"), "new\n");
    assert_eq!(
        h.tracker
            .get(&h.resolve("plain.txt"))
            .expect("recorded")
            .hash,
        hash_of(b"new\n")
    );
}

#[tokio::test]
async fn apply_patch_preserves_crlf_and_missing_final_newlines() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("crlf.txt", "one\r\ntwo\r\n");
    h.write_fixture("nofinal.txt", "a\nb");
    let patch = "--- a/crlf.txt\n+++ b/crlf.txt\n@@ -1,2 +1,2 @@\n one\r\n-two\r\n+TWO\r\n--- a/nofinal.txt\n+++ b/nofinal.txt\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+B\n\\ No newline at end of file\n--- /dev/null\n+++ b/raw.txt\n@@ -0,0 +1 @@\n+raw\n\\ No newline at end of file\n";
    ApplyPatchTool::new()
        .execute(json!({"patch": patch}), &h.ctx)
        .await
        .expect("crlf and no-newline patch");
    assert_eq!(h.read_fixture_bytes("crlf.txt"), b"one\r\nTWO\r\n");
    assert_eq!(h.read_fixture_bytes("nofinal.txt"), b"a\nB");
    assert_eq!(h.read_fixture_bytes("raw.txt"), b"raw");
}

#[tokio::test]
async fn apply_patch_applies_multiple_hunks_in_one_file() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture(
        "many.txt",
        "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\n",
    );
    let patch = r#"--- a/many.txt
+++ b/many.txt
@@ -1,3 +1,3 @@
 line1
-line2
+LINE2
 line3
@@ -6,3 +6,3 @@
 line6
-line7
+LINE7
 line8
"#;
    ApplyPatchTool::new()
        .execute(json!({"patch": patch}), &h.ctx)
        .await
        .expect("multiple hunks apply");
    assert_eq!(
        h.read_fixture("many.txt"),
        "line1\nLINE2\nline3\nline4\nline5\nline6\nLINE7\nline8\n"
    );
}

#[tokio::test]
async fn apply_patch_inserts_lines_with_zero_count_hunks() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("insert.txt", "a\nb\n");
    let patch = r#"--- a/insert.txt
+++ b/insert.txt
@@ -1,0 +2,1 @@
+middle
@@ -2,0 +3,1 @@
+tail
"#;
    ApplyPatchTool::new()
        .execute(json!({"patch": patch}), &h.ctx)
        .await
        .expect("zero-count insert hunks apply");
    assert_eq!(h.read_fixture("insert.txt"), "a\nmiddle\nb\ntail\n");
    assert_eq!(
        h.tracker
            .get(&h.resolve("insert.txt"))
            .expect("recorded")
            .hash,
        hash_of(b"a\nmiddle\nb\ntail\n")
    );
}

// ---------------------------------------------------------------------------
// Workspace containment and symlink safety (security regression tests)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn out_of_workspace_paths_and_symlinks_are_rejected_before_permission() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("inside.txt", "inside\n");
    let outside = TempDir::new().expect("outside tempdir");
    let victim = outside.path().join("victim.txt");
    std::fs::write(&victim, "original\n").expect("write outside victim");
    let victim_arg = victim.to_string_lossy().into_owned();

    // Absolute outside path.
    let error = ReadTool::new()
        .execute(json!({"path": &victim_arg}), &h.ctx)
        .await
        .expect_err("absolute outside read must be rejected");
    assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");
    let error = WriteTool::new()
        .execute(json!({"path": &victim_arg, "content": "pwned\n"}), &h.ctx)
        .await
        .expect_err("absolute outside write must be rejected");
    assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");

    // Relative traversal to a sibling temp directory.
    let outside_name = outside
        .path()
        .file_name()
        .expect("outside dir name")
        .to_string_lossy()
        .into_owned();
    let traversal = format!("../{outside_name}/victim.txt");
    let error = ReadTool::new()
        .execute(json!({"path": &traversal}), &h.ctx)
        .await
        .expect_err("traversal read must be rejected");
    assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");
    let error = WriteTool::new()
        .execute(json!({"path": &traversal, "content": "pwned\n"}), &h.ctx)
        .await
        .expect_err("traversal write must be rejected");
    assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");

    // Workspace symlink that resolves outside: read/edit/write/apply_patch all
    // reject before permission, and the outside file is never touched.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&victim, h.root().join("link.txt"))
            .expect("create escaping symlink");

        let error = ReadTool::new()
            .execute(json!({"path": "link.txt"}), &h.ctx)
            .await
            .expect_err("read through escaping symlink must be rejected");
        assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");

        let error = WriteTool::new()
            .execute(json!({"path": "link.txt", "content": "pwned\n"}), &h.ctx)
            .await
            .expect_err("write through escaping symlink must be rejected");
        assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");

        let error = EditTool::new()
            .execute(
                json!({"path": "link.txt", "old_string": "original", "new_string": "pwned"}),
                &h.ctx,
            )
            .await
            .expect_err("edit through escaping symlink must be rejected");
        assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");

        let patch = "--- a/link.txt\n+++ b/link.txt\n@@ -1 +1 @@\n-original\n+pwned\n";
        let error = ApplyPatchTool::new()
            .execute(json!({"patch": patch}), &h.ctx)
            .await
            .expect_err("apply_patch through escaping symlink must be rejected");
        assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");

        assert_eq!(
            std::fs::read_to_string(&victim).expect("read outside victim"),
            "original\n",
            "outside file must be unchanged"
        );
        assert!(
            std::fs::symlink_metadata(h.root().join("link.txt"))
                .expect("link metadata")
                .file_type()
                .is_symlink(),
            "escaping symlink must be left in place"
        );
    }

    assert!(
        h.permissions.requests().is_empty(),
        "containment rejection must happen before a permission prompt: {:?}",
        h.permissions.requests()
    );
    assert!(
        h.snapshots.calls().is_empty(),
        "no snapshot for rejected calls"
    );
    assert_eq!(h.read_fixture("inside.txt"), "inside\n");
}

#[cfg(unix)]
#[tokio::test]
async fn in_workspace_symlink_reads_and_edits_the_real_target_safely() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("real.txt", "old\n");
    h.write_fixture("real2.txt", "old2\n");
    std::os::unix::fs::symlink("real.txt", h.root().join("link.txt"))
        .expect("create in-workspace symlink");
    std::os::unix::fs::symlink("real2.txt", h.root().join("link2.txt"))
        .expect("create second in-workspace symlink");

    // Reading through an in-workspace symlink still works and tracks the
    // lexical path so a follow-up edit through the same spelling is allowed.
    let output = ReadTool::new()
        .execute(json!({"path": "link.txt"}), &h.ctx)
        .await
        .expect("read in-workspace symlink");
    assert!(output.content.contains("old"));
    assert!(h.tracker.get(&h.resolve("link.txt")).is_some());

    let output = EditTool::new()
        .execute(
            json!({"path": "link.txt", "old_string": "old", "new_string": "new"}),
            &h.ctx,
        )
        .await
        .expect("edit through in-workspace symlink");
    assert!(output.content.contains("Edited"));
    assert_eq!(h.read_fixture("real.txt"), "new\n");
    assert_eq!(
        std::fs::read_to_string(h.root().join("link.txt")).expect("link target read"),
        "new\n"
    );
    assert!(
        std::fs::symlink_metadata(h.root().join("link.txt"))
            .expect("link metadata")
            .file_type()
            .is_symlink(),
        "in-workspace symlink stays a symlink"
    );
    let snapshot_calls = h.snapshots.calls();
    assert_eq!(snapshot_calls.len(), 1);
    assert_eq!(
        std::fs::canonicalize(&snapshot_calls[0].paths[0]).expect("canonical snapshot path"),
        std::fs::canonicalize(h.resolve("real.txt")).expect("canonical real path"),
        "snapshot must record the real target, not the symlink spelling"
    );

    let output = WriteTool::new()
        .execute(json!({"path": "link2.txt", "content": "new2\n"}), &h.ctx)
        .await
        .expect("write through in-workspace symlink");
    assert!(output.content.contains("Wrote"));
    assert_eq!(h.read_fixture("real2.txt"), "new2\n");
    assert!(h.tracker.get(&h.resolve("link2.txt")).is_some());
}
