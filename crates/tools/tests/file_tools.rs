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
    previews: Mutex<Vec<Option<String>>>,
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
        self.previews.lock().unwrap().push(request.description);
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
    before_return: Mutex<Option<Box<dyn FnOnce() + Send>>>,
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
        if let Some(action) = self.before_return.lock().unwrap().take() {
            action();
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
    let guidance = edit.definition().description;
    for behavior in [
        "original indentation",
        "omit read line numbers",
        "serializes edits to the same file",
        "non-overlapping edits together",
        "stale hash aborts",
    ] {
        assert!(
            guidance.contains(behavior),
            "missing edit guidance: {behavior}"
        );
    }
    assert_eq!(
        edit.affected_paths(&json!({"path":"project/lib.rs","old_string":"a","new_string":"b"})),
        [std::env::current_dir().unwrap().join("project/lib.rs")]
    );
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
async fn read_requires_a_positive_integer_limit_in_both_schemas_before_permission() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("lines.txt", "one\ntwo\n");
    for read in [ReadTool::new(), ReadTool::for_agent()] {
        let definition = read.definition();
        let field = &definition.parameters["properties"]["limit"];
        assert_eq!(field["type"], "integer");
        assert_eq!(field["minimum"], 1);
        for limit in [json!(-1), json!(0), json!(1.5)] {
            let error = read
                .execute(json!({"path":"lines.txt", "limit":limit}), &h.ctx)
                .await
                .unwrap_err();
            assert!(matches!(
                error,
                ToolError::InvalidInput(_) | ToolError::InvalidArguments(_)
            ));
        }
        assert!(h.permissions.requests().is_empty());
    }
    for read in [ReadTool::new(), ReadTool::for_agent()] {
        let page = read
            .execute(json!({"path":"lines.txt", "limit":1}), &h.ctx)
            .await
            .unwrap();
        assert!(page.content.contains("1: one"));
        assert!(!page.content.contains("2: two"));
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
// 2b. read images (T100)
// ---------------------------------------------------------------------------

/// Real 2×2 red images generated with Pillow and embedded as base64 so the
/// tests exercise actual PNG/JPEG/WebP/GIF bytes (all four allowed types).
const PNG_2X2_RED_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEklEQVR4nGN8oKDAwMDAxAAGAA5qASS8MdRUAAAAAElFTkSuQmCC";
const JPEG_2X2_RED_B64: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDABALDA4MChAODQ4SERATGCgaGBYWGDEjJR0oOjM9PDkzODdASFxOQERXRTc4UG1RV19iZ2hnPk1xeXBkeFxlZ2P/2wBDARESEhgVGC8aGi9jQjhCY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2P/wAARCAACAAIDASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwDLooorgPrT/9k=";
const WEBP_2X2_RED_B64: &str = "UklGRh4AAABXRUJQVlA4TBEAAAAvAUAAAAdQkIIXpP+BiOh/AAA=";
const GIF_2X2_RED_B64: &str = "R0lGODdhAgACAIEAAOAgIAAAAAAAAAAAACwAAAAAAgACAAAIBgABCAQQEAA7";

fn image_fixture(base64: &str) -> Vec<u8> {
    opencode_core::decode_base64(base64).expect("decode image fixture")
}

fn image_fixtures() -> [(&'static str, &'static str, &'static str); 4] {
    [
        ("red.png", "image/png", PNG_2X2_RED_B64),
        ("photo.jpg", "image/jpeg", JPEG_2X2_RED_B64),
        ("square.webp", "image/webp", WEBP_2X2_RED_B64),
        ("anim.gif", "image/gif", GIF_2X2_RED_B64),
    ]
}

#[test]
fn read_definition_documents_images_and_keeps_the_schema_contract() {
    let read = ReadTool::new();
    let definition = read.definition();
    assert_eq!(definition.name, "read");
    assert!(
        definition
            .description
            .starts_with("Read a file: text, images and PDFs."),
        "description: {}",
        definition.description
    );
    assert!(definition.description.contains("PNG, JPEG, WebP and GIF"));
    assert!(definition.description.contains("4 MiB"));
    assert!(definition.description.contains("%PDF- header"));
    assert!(definition.description.contains("--- Page N ---"));
    assert!(definition.description.contains("no OCR"));
    assert!(definition.description.contains("32 MiB"));
    assert!(definition.description.contains("200 pages"));
    assert!(definition
        .description
        .contains("200000 extracted characters"));
    assert!(definition.description.contains("15 seconds"));
    assert!(definition
        .description
        .contains("offset and limit are ignored for PDFs"));
    assert!(definition.parameters["properties"]["path"]["description"]
        .as_str()
        .is_some_and(|description| description.contains("PDF")));
    assert_eq!(definition.parameters["required"], json!(["path"]));
    assert_eq!(definition.parameters["additionalProperties"], json!(false));
    assert!(definition.parameters["properties"]["path"].is_object());
    assert!(definition.parameters["properties"]["offset"].is_object());
    assert!(definition.parameters["properties"]["limit"].is_object());
    assert_eq!(read.permission_action(), Some(PermissionAction::Read));
    assert!(read.is_read_only());
}

#[tokio::test]
async fn read_returns_real_png_jpeg_webp_gif_images_as_tool_result_media() {
    let mut h = Harness::new(AgentMode::Build);
    let lsp = h.enable_lsp();
    for (relative, mime, base64) in image_fixtures() {
        let bytes = image_fixture(base64);
        assert!(
            bytes.contains(&0),
            "{relative} must contain NUL bytes so the test proves images are sniffed before the binary check"
        );
        let path = h.write_fixture(&format!("assets/{relative}"), &bytes);
        let target = normalize_path(&path);
        let output = read_file(&h, &format!("assets/{relative}")).await;

        // Text names the image; valid image bytes never produce the NUL error.
        assert_eq!(
            output.content,
            format!(
                "Read image successfully: {target} ({mime}, {} bytes)",
                bytes.len()
            )
        );
        assert!(!output.content.contains("binary file"));
        assert!(!output.truncated);
        assert!(output.diff.is_none());

        // The validated T75 payload is attached with the logical basename.
        assert_eq!(output.images.len(), 1);
        let image = &output.images[0];
        assert_eq!(image.media_type, mime);
        assert_eq!(image.name.as_deref(), Some(relative));
        assert_eq!(image.data, base64);
        assert_eq!(image_fixture(&image.data), bytes);

        assert_eq!(output.metadata["path"], json!(target));
        assert_eq!(output.metadata["image"], json!(true));
        assert_eq!(output.metadata["media_type"], json!(mime));
        assert_eq!(output.metadata["bytes"], json!(bytes.len()));
        assert_eq!(output.metadata["offset_ignored"], json!(false));

        // Image reads never record the edit tracker or publish diagnostics.
        assert!(h.tracker.get(&path).is_none());
    }
    assert!(lsp.calls().is_empty(), "images are not LSP files");
    assert!(h.drain_events().is_empty());
    let requests = h.permissions.requests();
    assert_eq!(requests.len(), 4);
    assert!(requests
        .iter()
        .all(|(action, _)| *action == PermissionAction::Read));
    assert!(h.snapshots.calls().is_empty());
}

#[tokio::test]
async fn read_image_ignores_offset_and_limit_with_a_note() {
    let h = Harness::new(AgentMode::Build);
    let bytes = image_fixture(PNG_2X2_RED_B64);
    let path = h.write_fixture("diagrams/flow.png", &bytes);
    let target = normalize_path(&path);
    let read = ReadTool::new();

    let plain = read
        .execute(json!({"path": "diagrams/flow.png"}), &h.ctx)
        .await
        .expect("plain image read");
    let paged = read
        .execute(
            json!({"path": "diagrams/flow.png", "offset": 3, "limit": 1}),
            &h.ctx,
        )
        .await
        .expect("image read with offset/limit");

    assert_eq!(plain.images.len(), 1);
    assert_eq!(
        plain.content,
        format!(
            "Read image successfully: {target} (image/png, {} bytes)",
            bytes.len()
        )
    );
    assert!(!plain.content.contains("ignored"));
    assert_eq!(
        paged.images, plain.images,
        "whole image is attached either way"
    );
    assert_eq!(paged.metadata["offset_ignored"], json!(true));
    assert_eq!(paged.metadata["bytes"], json!(bytes.len()));
    assert!(!paged.truncated);
    assert!(paged.content.starts_with(&plain.content));
    assert!(
        paged
            .content
            .contains("offset and limit are ignored for images; the whole image is attached as a tool-result image"),
        "content: {}",
        paged.content
    );

    // Either argument alone is noted, and zero values keep the existing
    // validation errors before any filesystem access.
    let only_offset = read
        .execute(json!({"path": "diagrams/flow.png", "offset": 2}), &h.ctx)
        .await
        .expect("offset only");
    assert_eq!(only_offset.metadata["offset_ignored"], json!(true));
    assert_eq!(only_offset.images, plain.images);
    let only_limit = read
        .execute(json!({"path": "diagrams/flow.png", "limit": 10}), &h.ctx)
        .await
        .expect("limit only");
    assert_eq!(only_limit.metadata["offset_ignored"], json!(true));
    assert_eq!(only_limit.images, plain.images);
    for args in [
        json!({"path": "diagrams/flow.png", "offset": 0}),
        json!({"path": "diagrams/flow.png", "limit": 0}),
    ] {
        let message = expect_invalid_input(
            read.execute(args, &h.ctx)
                .await
                .expect_err("zero offset/limit stays invalid"),
        );
        assert!(message.contains("positive integer"), "message: {message}");
    }
}

#[tokio::test]
async fn read_sniffs_image_bytes_regardless_of_file_extension() {
    let h = Harness::new(AgentMode::Build);

    // PNG bytes in an unknown-extension file still sniff as PNG.
    h.write_fixture("payload.dat", image_fixture(PNG_2X2_RED_B64));
    let output = read_file(&h, "payload.dat").await;
    assert_eq!(output.images.len(), 1);
    assert_eq!(output.images[0].media_type, "image/png");
    assert_eq!(output.images[0].name.as_deref(), Some("payload.dat"));
    assert!(output.content.contains("(image/png,"));

    // A JPEG named .png is served as JPEG: magic bytes, not the extension,
    // decide the attached media type (no MIME/extension mismatch error).
    h.write_fixture("actually-jpeg.png", image_fixture(JPEG_2X2_RED_B64));
    let output = read_file(&h, "actually-jpeg.png").await;
    assert_eq!(output.images.len(), 1);
    assert_eq!(output.images[0].media_type, "image/jpeg");
    assert!(output.content.contains("(image/jpeg,"));

    // Text content with an image extension keeps the unchanged text path.
    h.write_fixture("notes.png", "just text\nsecond line\n");
    let output = read_file(&h, "notes.png").await;
    assert!(output.images.is_empty());
    assert_eq!(output.content, "1: just text\n2: second line\n");
    assert_eq!(output.metadata["total_lines"], json!(2));
}

#[tokio::test]
async fn read_image_enforces_the_4_mib_cap_including_the_exact_boundary() {
    let h = Harness::new(AgentMode::Build);
    let cap = opencode_core::image::MAX_TOOL_RESULT_IMAGE_BYTES;
    assert_eq!(cap, 4 * 1024 * 1024);
    let signature = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut exact = vec![0u8; cap];
    exact[..signature.len()].copy_from_slice(&signature);
    h.write_fixture("exact-cap.png", &exact);
    let exact_path = h.root().join("exact-cap.png");
    let output = read_file(&h, "exact-cap.png").await;
    assert_eq!(output.images.len(), 1);
    assert_eq!(output.images[0].media_type, "image/png");
    assert_eq!(
        opencode_core::decode_base64(&output.images[0].data)
            .expect("decode exact cap payload")
            .len(),
        cap
    );
    assert_eq!(output.metadata["bytes"], json!(cap));
    assert!(output.content.contains("4194304 bytes"));

    // One byte over the cap is rejected before base64 encoding / attaching,
    // with the clean T75-sized error and no tracker or image payload.
    let mut too_big = exact.clone();
    too_big.push(0);
    let too_big_path = h.write_fixture("too-big.png", &too_big);
    let message = expect_invalid_input(
        ReadTool::new()
            .execute(json!({"path": "too-big.png"}), &h.ctx)
            .await
            .expect_err("oversized image rejected"),
    );
    assert!(
        message.starts_with("Image is too large to read (max 4 MiB): "),
        "message: {message}"
    );
    assert!(message.contains("4194305 bytes"), "message: {message}");
    assert!(
        message.contains(&normalize_path(&too_big_path)),
        "message: {message}"
    );
    assert!(h.tracker.get(&too_big_path).is_none());
    assert!(h.tracker.get(&exact_path).is_none());
}

#[tokio::test]
async fn read_rejects_corrupt_and_unsupported_binaries_cleanly() {
    let h = Harness::new(AgentMode::Build);
    let read = ReadTool::new();

    // A truncated PNG signature is not an allowed image; the fallthrough keeps
    // the existing clean UTF-8 rejection (no binary garbage, no image).
    h.write_fixture("broken.png", [0x89, b'P', b'N', b'G']);
    let message = expect_invalid_input(
        read.execute(json!({"path": "broken.png"}), &h.ctx)
            .await
            .expect_err("truncated image signature"),
    );
    assert!(message.contains("not valid UTF-8 text"), "{message}");
    assert!(
        message.contains("PNG, JPEG, WebP or GIF images, and PDFs only"),
        "{message}"
    );

    // Unsupported binary formats (BMP/TIFF/archives) keep the binary
    // rejection, which now names the supported media honestly. PDFs are no
    // longer in this bucket (T108); a `.pdf` without the magic header gets its
    // own clear error (see the PDF tests below).
    let bmp = b"BM\x36\x00\x00\x00\x00\x00\x00\x00\x36\x00\x00\x00";
    h.write_fixture("bitmap.bmp", bmp);
    let message = expect_invalid_input(
        read.execute(json!({"path": "bitmap.bmp"}), &h.ctx)
            .await
            .expect_err("unsupported binary rejected"),
    );
    assert!(
        message.contains("binary file (contains NUL bytes)"),
        "{message}"
    );
    assert!(
        message.contains("PNG, JPEG, WebP or GIF images, and PDFs only"),
        "{message}"
    );

    // SVG is UTF-8 markup and not in the allowlist, so it stays a text read.
    h.write_fixture(
        "vector.svg",
        "<svg xmlns=\"http://www.w3.org/2000/svg\"><rect/></svg>\n",
    );
    let output = read_file(&h, "vector.svg").await;
    assert!(output.images.is_empty());
    assert!(output.content.starts_with("1: <svg"));

    // An empty file (even with an image extension) does not sniff as an image
    // and keeps the exact existing empty-text result and tracker hash.
    let empty_path = h.write_fixture("empty.png", b"");
    let output = read_file(&h, "empty.png").await;
    assert_eq!(output.content, "");
    assert!(output.images.is_empty());
    assert_eq!(output.metadata["total_lines"], json!(0));
    assert!(h.tracker.get(&empty_path).is_some());
}

#[tokio::test]
async fn read_image_is_allowed_in_plan_and_explore_modes() {
    for mode in [AgentMode::Plan, AgentMode::Explore] {
        let h = Harness::new(mode);
        let path = h.write_fixture("red.png", image_fixture(PNG_2X2_RED_B64));
        let output = read_file(&h, "red.png").await;
        assert_eq!(output.images.len(), 1, "mode {mode:?}");
        assert_eq!(output.images[0].media_type, "image/png");
        assert_eq!(output.images[0].name.as_deref(), Some("red.png"));
        let target = normalize_path(&path);
        assert!(output
            .content
            .starts_with(&format!("Read image successfully: {target} (image/png, ")));
        // The permission target stays the normalised logical path, action Read.
        assert_eq!(
            h.permissions.requests(),
            vec![(PermissionAction::Read, target)]
        );
        assert!(h.snapshots.calls().is_empty());
        assert!(h.tracker.get(&path).is_none());
    }
}

#[tokio::test]
async fn read_image_enforces_workspace_guard_and_read_permission() {
    let h = Harness::new(AgentMode::Build);
    let read = ReadTool::new();

    // Missing image → existing NotFound.
    let error = read
        .execute(json!({"path": "missing.png"}), &h.ctx)
        .await
        .expect_err("missing image");
    assert!(
        matches!(&error, ToolError::NotFound(target) if target.ends_with("missing.png")),
        "{error:?}"
    );

    // Outside-workspace absolute target is refused before the permission prompt.
    let outside = tempfile::tempdir().expect("outside tempdir");
    let outside_image = outside.path().join("outside.png");
    std::fs::write(&outside_image, image_fixture(PNG_2X2_RED_B64)).expect("write outside image");
    let before = h.permissions.requests().len();
    let error = read
        .execute(json!({"path": outside_image.to_string_lossy()}), &h.ctx)
        .await
        .expect_err("outside image refused");
    assert!(
        matches!(&error, ToolError::InvalidInput(message) if message.contains("resolves outside the workspace")),
        "{error:?}"
    );
    assert_eq!(
        h.permissions.requests().len(),
        before,
        "containment failures never reach the permission prompt"
    );

    // `..` traversal is refused the same way.
    let error = read
        .execute(json!({"path": "../outside.png"}), &h.ctx)
        .await
        .expect_err("traversal refused");
    assert!(
        matches!(error, ToolError::InvalidInput(_)),
        "traversal must be InvalidInput"
    );

    // A denied read permission keeps the exact PermissionDenied target and
    // returns no image media.
    let path = h.write_fixture("secret.png", image_fixture(PNG_2X2_RED_B64));
    h.permissions.deny_target_containing("secret.png");
    let error = read
        .execute(json!({"path": "secret.png"}), &h.ctx)
        .await
        .expect_err("denied image read");
    assert_eq!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Read,
            target: normalize_path(&path),
        }
    );
    assert!(h.tracker.get(&path).is_none());
    assert!(h
        .permissions
        .requests()
        .iter()
        .all(|(action, _)| *action == PermissionAction::Read));
}

#[cfg(unix)]
#[tokio::test]
async fn read_image_rejects_symlink_escapes_and_allows_workspace_symlinks() {
    use std::os::unix::fs::symlink;

    let h = Harness::new(AgentMode::Build);
    let outside = tempfile::tempdir().expect("outside tempdir");
    let outside_image = outside.path().join("outside.png");
    std::fs::write(&outside_image, image_fixture(PNG_2X2_RED_B64)).expect("write outside image");
    symlink(&outside_image, h.root().join("escape.png")).expect("create escaping symlink");

    let error = ReadTool::new()
        .execute(json!({"path": "escape.png"}), &h.ctx)
        .await
        .expect_err("symlink escape refused");
    assert!(
        matches!(&error, ToolError::InvalidInput(message) if message.contains("resolves outside the workspace")),
        "{error:?}"
    );
    assert!(
        h.permissions.requests().is_empty(),
        "a symlink escape is a containment failure, not a permission prompt"
    );

    // An in-workspace symlink is allowed: bytes come from the real file while
    // the display path/name and permission target keep the logical link name.
    let bytes = image_fixture(PNG_2X2_RED_B64);
    let real = h.write_fixture("assets/real.png", &bytes);
    let alias = h.root().join("alias.png");
    symlink(&real, &alias).expect("create workspace symlink");
    let output = read_file(&h, "alias.png").await;
    assert_eq!(output.images.len(), 1);
    assert_eq!(output.images[0].name.as_deref(), Some("alias.png"));
    assert_eq!(output.images[0].data, PNG_2X2_RED_B64);
    let target = normalize_path(&alias);
    assert_eq!(
        output.content,
        format!(
            "Read image successfully: {target} (image/png, {} bytes)",
            bytes.len()
        )
    );
    assert_eq!(
        h.permissions.requests(),
        vec![(PermissionAction::Read, target)]
    );
    assert!(h.tracker.get(&alias).is_none());
}

#[tokio::test]
async fn read_directory_still_returns_the_existing_io_error() {
    // T100 does not add directory support: reading a path that is a directory
    // keeps the historical `read` I/O failure (the `list` tool lists trees).
    let h = Harness::new(AgentMode::Build);
    std::fs::create_dir_all(h.root().join("folder")).expect("create folder");
    let error = ReadTool::new()
        .execute(json!({"path": "folder"}), &h.ctx)
        .await
        .expect_err("directory read still fails");
    match error {
        ToolError::Io(message) => {
            assert!(message.starts_with("failed to read "), "{message}");
            assert!(message.contains("folder"), "{message}");
        }
        other => panic!("expected ToolError::Io for a directory, got {other:?}"),
    }
    assert_eq!(
        h.permissions.requests(),
        vec![(
            PermissionAction::Read,
            normalize_path(&h.root().join("folder"))
        )]
    );
    assert!(h.tracker.get(&h.root().join("folder")).is_none());
}

// ---------------------------------------------------------------------------
// 2c. read PDFs (T108)
// ---------------------------------------------------------------------------

/// Encode test text as WinAnsi bytes (Latin-1 code points map to the same byte
/// in WinAnsi, so `é`, `ï`, `û`, `ç` come out as the expected single bytes).
fn pdf_winansi(text: &str) -> Vec<u8> {
    text.chars()
        .map(|character| {
            let code = u32::from(character);
            assert!(
                code <= 0xFF,
                "test fixture text must fit WinAnsi: {character:?}"
            );
            code as u8
        })
        .collect()
}

/// Escape WinAnsi bytes for a PDF literal string `(...)`.
fn pdf_literal_string(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for &byte in bytes {
        match byte {
            b'(' | b')' | b'\\' => {
                out.push(b'\\');
                out.push(byte);
            }
            0x20..=0x7E | 0x80..=0xFF => out.push(byte),
            other => out.extend_from_slice(format!("\\{other:03o}").as_bytes()),
        }
    }
    out
}

/// Build a simple Helvetica text content stream (`BT ... ET`).
fn pdf_text_stream(lines: &[&str]) -> Vec<u8> {
    let mut content: Vec<u8> = b"BT /F1 12 Tf\n".to_vec();
    for (index, line) in lines.iter().enumerate() {
        let y = 720 - (index as i32) * 16;
        content.extend_from_slice(format!("1 0 0 1 72 {y} Tm (").as_bytes());
        content.extend_from_slice(&pdf_literal_string(&pdf_winansi(line)));
        content.extend_from_slice(b") Tj\n");
    }
    content.extend_from_slice(b"ET");
    content
}

fn pdf_adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

/// Wrap `data` in a valid zlib stream made of DEFLATE *stored* blocks. No
/// compression crate is needed: `/Filter /FlateDecode` still exercises the
/// real PDF stream decoding path with a standards-compliant zlib stream.
fn pdf_zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut chunks = data.chunks(65_535).peekable();
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    } else {
        while let Some(chunk) = chunks.next() {
            let last = chunks.peek().is_none();
            out.push(if last { 0x01 } else { 0x00 });
            let length = chunk.len() as u16;
            out.extend_from_slice(&length.to_le_bytes());
            out.extend_from_slice(&(!length).to_le_bytes());
            out.extend_from_slice(chunk);
        }
    }
    out.extend_from_slice(&pdf_adler32(data).to_be_bytes());
    out
}

fn pdf_unicode_cmap() -> Vec<u8> {
    b"/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def
/CMapName /Adobe-Identity-UCS def
/CMapType 2 def
1 begincodespacerange
<00> <FF>
endcodespacerange
3 beginbfchar
<01> <03B1>
<02> <4E16>
<03> <2192>
endbfchar
endcmap
CMapName currentdict /CMap defineresource pop
end
end
"
    .to_vec()
}

#[derive(Clone)]
struct PdfPageSpec {
    content: Vec<u8>,
    media_box: bool,
}

/// In-test PDF generator (no binary fixtures in the repository). Builds real
/// single/multi-page PDFs with xref offsets, standard Helvetica fonts, an
/// optional ToUnicode CMap, optional FlateDecode content streams and an
/// optional padding stream object for size-cap boundary tests.
#[derive(Clone)]
struct PdfFixture {
    pages: Vec<PdfPageSpec>,
    compress: bool,
    unicode_cmap: bool,
    padding: usize,
}

impl PdfFixture {
    fn new() -> Self {
        Self {
            pages: Vec::new(),
            compress: false,
            unicode_cmap: false,
            padding: 0,
        }
    }

    fn compressed(mut self) -> Self {
        self.compress = true;
        self
    }

    fn unicode_cmap(mut self) -> Self {
        self.unicode_cmap = true;
        self
    }

    fn padding(mut self, padding: usize) -> Self {
        self.padding = padding;
        self
    }

    fn text_page(mut self, lines: &[&str]) -> Self {
        self.pages.push(PdfPageSpec {
            content: pdf_text_stream(lines),
            media_box: true,
        });
        self
    }

    fn owned_text_page(mut self, lines: Vec<String>) -> Self {
        let borrowed: Vec<&str> = lines.iter().map(String::as_str).collect();
        self.pages.push(PdfPageSpec {
            content: pdf_text_stream(&borrowed),
            media_box: true,
        });
        self
    }

    fn raw_page(mut self, content: &[u8]) -> Self {
        self.pages.push(PdfPageSpec {
            content: content.to_vec(),
            media_box: true,
        });
        self
    }

    fn no_media_box_page(mut self, lines: &[&str]) -> Self {
        self.pages.push(PdfPageSpec {
            content: pdf_text_stream(lines),
            media_box: false,
        });
        self
    }

    fn build(&self) -> Vec<u8> {
        let page_count = self.pages.len();
        let mut next_id = 4usize;
        let mut page_ids = Vec::new();
        let mut content_ids = Vec::new();
        for _ in 0..page_count {
            page_ids.push(next_id);
            content_ids.push(next_id + 1);
            next_id += 2;
        }
        let unicode_id = if self.unicode_cmap {
            let id = next_id;
            next_id += 1;
            Some(id)
        } else {
            None
        };
        let pad_id = if self.padding > 0 {
            let id = next_id;
            next_id += 1;
            Some(id)
        } else {
            None
        };
        let mut objects: Vec<Vec<u8>> = vec![Vec::new(); next_id];
        objects[1] = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
        let kids = page_ids
            .iter()
            .map(|id| format!("{id} 0 R"))
            .collect::<Vec<_>>()
            .join(" ");
        objects[2] = format!("<< /Type /Pages /Kids [{kids}] /Count {page_count} >>").into_bytes();
        let to_unicode = unicode_id
            .map(|id| format!(" /ToUnicode {id} 0 R"))
            .unwrap_or_default();
        objects[3] = format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding{to_unicode} >>"
        )
        .into_bytes();
        for (index, page) in self.pages.iter().enumerate() {
            let page_id = page_ids[index];
            let content_id = content_ids[index];
            let media_box = if page.media_box {
                " /MediaBox [0 0 612 792]"
            } else {
                ""
            };
            objects[page_id] = format!(
                "<< /Type /Page /Parent 2 0 R{media_box} /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
            )
            .into_bytes();
            let data = if self.compress {
                pdf_zlib_stored(&page.content)
            } else {
                page.content.clone()
            };
            let filter = if self.compress {
                " /Filter /FlateDecode"
            } else {
                ""
            };
            let mut stream = format!("<< /Length {}{filter} >>\nstream\n", data.len()).into_bytes();
            stream.extend_from_slice(&data);
            stream.extend_from_slice(b"\nendstream");
            objects[content_id] = stream;
        }
        if let Some(id) = unicode_id {
            let cmap = pdf_unicode_cmap();
            let mut stream = format!("<< /Length {} >>\nstream\n", cmap.len()).into_bytes();
            stream.extend_from_slice(&cmap);
            stream.extend_from_slice(b"\nendstream");
            objects[id] = stream;
        }
        if let Some(id) = pad_id {
            let mut stream = format!("<< /Length {} >>\nstream\n", self.padding).into_bytes();
            stream.extend(std::iter::repeat_n(b'P', self.padding));
            stream.extend_from_slice(b"\nendstream");
            objects[id] = stream;
        }
        let mut out: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
        let mut offsets = vec![0usize; next_id];
        for id in 1..next_id {
            offsets[id] = out.len();
            out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
            out.extend_from_slice(&objects[id]);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {next_id}\n").as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for offset in offsets.iter().skip(1) {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size {next_id} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n")
                .as_bytes(),
        );
        out
    }
}

/// Grow a fixture with its unused padding stream until the file is exactly
/// `target` bytes long (the xref stays valid).
fn pdf_at_exact_size(fixture: &PdfFixture, target: usize) -> Vec<u8> {
    let base = fixture.clone().padding(0).build().len();
    assert!(
        target > base + 128,
        "target must leave room for the padding stream"
    );
    let mut padding = target - base;
    for _ in 0..8 {
        let bytes = fixture.clone().padding(padding).build();
        if bytes.len() == target {
            return bytes;
        }
        if bytes.len() < target {
            padding += target - bytes.len();
        } else {
            padding -= bytes.len() - target;
        }
    }
    panic!("could not size the test PDF to exactly {target} bytes");
}

/// Real RC4-128 encrypted PDFs (pypdf-generated) of a one-page document whose
/// text is `T108_ENCRYPTED_MARKER_DO_NOT_LEAK`: one with user password
/// `secret` + owner password `owner-secret`, one with only an owner password
/// (opens with an empty user password). Embedded so the tests exercise real
/// encryption dictionaries rather than a hand-rolled stub.
const PDF_ENCRYPTED_USER_B64: &str = "JVBERi0xLjQKJeLjz9MKMSAwIG9iago8PAovUHJvZHVjZXIgPDc5NGMyMGE1ZjU+Cj4+CmVuZG9iagoyIDAgb2JqCjw8Ci9UeXBlIC9QYWdlcwovQ291bnQgMQovS2lkcyBbIDQgMCBSIF0KPj4KZW5kb2JqCjMgMCBvYmoKPDwKL1R5cGUgL0NhdGFsb2cKL1BhZ2VzIDIgMCBSCj4+CmVuZG9iago0IDAgb2JqCjw8Ci9UeXBlIC9QYWdlCi9NZWRpYUJveCBbIDAgMCA2MTIgNzkyIF0KL1Jlc291cmNlcyA8PAovRm9udCA8PAovRjEgNSAwIFIKPj4KPj4KL0NvbnRlbnRzIDYgMCBSCi9QYXJlbnQgMiAwIFIKPj4KZW5kb2JqCjUgMCBvYmoKPDwKL1R5cGUgL0ZvbnQKL1N1YnR5cGUgL1R5cGUxCi9CYXNlRm9udCAvSGVsdmV0aWNhCi9FbmNvZGluZyAvV2luQW5zaUVuY29kaW5nCj4+CmVuZG9iago2IDAgb2JqCjw8Ci9GaWx0ZXIgL0ZsYXRlRGVjb2RlCi9MZW5ndGggNzcKPj4Kc3RyZWFtCj4RcXVZRDhUcLoDbGzxocKCeRsggIJHDyhHrmlwBQ7Fm3i1nwwMkyic5KzLIF5sRT3awjzB3QfHeWcCQD0hT6dZEd14zQ7cg5qLb6nhCmVuZHN0cmVhbQplbmRvYmoKNyAwIG9iago8PAovViAyCi9SIDMKL0xlbmd0aCAxMjgKL1AgNDI5NDk2NzI5MgovRmlsdGVyIC9TdGFuZGFyZAovTyA8Y2FlMTJhMTM3MDY0MzdiMmExMzNhMjAyMWMyYzdmMWYxYjA2OTJkODcwNjZlZmRiZWY3YjFiMDBlNmM2MDc1OD4KL1UgPDI4ZjMwM2ZiNDI5YmM3ZTA5Y2Q1YzE1MGRlZjRjOTNmMjhiZjRlNWU0ZTc1OGE0MTY0MDA0ZTU2ZmZmYTAxMDg+Cj4+CmVuZG9iagp4cmVmCjAgOAowMDAwMDAwMDAwIDY1NTM1IGYgCjAwMDAwMDAwMTUgMDAwMDAgbiAKMDAwMDAwMDA1OSAwMDAwMCBuIAowMDAwMDAwMTE4IDAwMDAwIG4gCjAwMDAwMDAxNjcgMDAwMDAgbiAKMDAwMDAwMDI5NSAwMDAwMCBuIAowMDAwMDAwMzkyIDAwMDAwIG4gCjAwMDAwMDA1NDAgMDAwMDAgbiAKdHJhaWxlcgo8PAovU2l6ZSA4Ci9Sb290IDMgMCBSCi9JbmZvIDEgMCBSCi9JRCBbIDxhZmZmZTcyNWM3OGQ3ODBmMmQ3NjkwMmY4NjBmYjhjNj4gPGFmZmZlNzI1Yzc4ZDc4MGYyZDc2OTAyZjg2MGZiOGM2PiBdCi9FbmNyeXB0IDcgMCBSCj4+CnN0YXJ0eHJlZgo3NTUKJSVFT0YK";
const PDF_ENCRYPTED_OWNER_B64: &str = "JVBERi0xLjQKJeLjz9MKMSAwIG9iago8PAovUHJvZHVjZXIgPDk3MjA0Njg0ZmQ+Cj4+CmVuZG9iagoyIDAgb2JqCjw8Ci9UeXBlIC9QYWdlcwovQ291bnQgMQovS2lkcyBbIDQgMCBSIF0KPj4KZW5kb2JqCjMgMCBvYmoKPDwKL1R5cGUgL0NhdGFsb2cKL1BhZ2VzIDIgMCBSCj4+CmVuZG9iago0IDAgb2JqCjw8Ci9UeXBlIC9QYWdlCi9NZWRpYUJveCBbIDAgMCA2MTIgNzkyIF0KL1Jlc291cmNlcyA8PAovRm9udCA8PAovRjEgNSAwIFIKPj4KPj4KL0NvbnRlbnRzIDYgMCBSCi9QYXJlbnQgMiAwIFIKPj4KZW5kb2JqCjUgMCBvYmoKPDwKL1R5cGUgL0ZvbnQKL1N1YnR5cGUgL1R5cGUxCi9CYXNlRm9udCAvSGVsdmV0aWNhCi9FbmNvZGluZyAvV2luQW5zaUVuY29kaW5nCj4+CmVuZG9iago2IDAgb2JqCjw8Ci9GaWx0ZXIgL0ZsYXRlRGVjb2RlCi9MZW5ndGggNzcKPj4Kc3RyZWFtCswJU42/Nq392Jtzi+MLg9lWMMDmRiknz6BwsORoeDkIa7A5/nv3n+BOD7nNN+IYq58lGlEUyDkKiqbZymbhOrmoPGZZsSrqKgE0hG26CmVuZHN0cmVhbQplbmRvYmoKNyAwIG9iago8PAovViAyCi9SIDMKL0xlbmd0aCAxMjgKL1AgNDI5NDk2NzI5MgovRmlsdGVyIC9TdGFuZGFyZAovTyA8OTEzYjA3M2Y1YjY1OTU0YzhiNmRhMjIxNjk5NzFhMTc3YjdlNmQ5NGExMDZmZjc1YzBjMTYyOTZiYzE1NDEyZT4KL1UgPDJiYjFkOTdmOTkyMGU3ZDNkZWFmYWUzOWNiZDU2NGJjMjhiZjRlNWU0ZTc1OGE0MTY0MDA0ZTU2ZmZmYTAxMDg+Cj4+CmVuZG9iagp4cmVmCjAgOAowMDAwMDAwMDAwIDY1NTM1IGYgCjAwMDAwMDAwMTUgMDAwMDAgbiAKMDAwMDAwMDA1OSAwMDAwMCBuIAowMDAwMDAwMTE4IDAwMDAwIG4gCjAwMDAwMDAxNjcgMDAwMDAgbiAKMDAwMDAwMDI5NSAwMDAwMCBuIAowMDAwMDAwMzkyIDAwMDAwIG4gCjAwMDAwMDA1NDAgMDAwMDAgbiAKdHJhaWxlcgo8PAovU2l6ZSA4Ci9Sb290IDMgMCBSCi9JbmZvIDEgMCBSCi9JRCBbIDxiNWE0MjNiNmY4ZWIzNGM4MGEzYWU2MzdkMGFmOWE4Nz4gPGI1YTQyM2I2ZjhlYjM0YzgwYTNhZTYzN2QwYWY5YTg3PiBdCi9FbmNyeXB0IDcgMCBSCj4+CnN0YXJ0eHJlZgo3NTUKJSVFT0YK";

#[tokio::test]
async fn read_pdf_extracts_text_from_compressed_multi_page_files() {
    let mut h = Harness::new(AgentMode::Build);
    let lsp = h.enable_lsp();
    let bytes = PdfFixture::new()
        .compressed()
        .text_page(&[
            "T108_PDF_MARKER_7Q",
            "Hello from page one",
            "café naïve résumé",
        ])
        .text_page(&["Second page marker: PAGE2_OK_42", "Another line"])
        .build();
    let path = h.write_fixture("docs/report.pdf", &bytes);
    let target = normalize_path(&path);
    let output = read_file(&h, "docs/report.pdf").await;

    assert!(
        output.images.is_empty(),
        "PDFs are text results, not images"
    );
    assert!(!output.truncated);
    assert!(output.diff.is_none());
    assert_eq!(
        output.content,
        "--- Page 1 ---\nT108_PDF_MARKER_7Q\nHello from page one\ncafé naïve résumé\n\n--- Page 2 ---\nSecond page marker: PAGE2_OK_42\nAnother line\n"
    );
    let page_one = output
        .content
        .find("T108_PDF_MARKER_7Q")
        .expect("page 1 marker present");
    let page_two = output
        .content
        .find("PAGE2_OK_42")
        .expect("page 2 marker present");
    assert!(page_one < page_two, "pages stay in document order");

    assert_eq!(output.metadata["path"], json!(target));
    assert_eq!(output.metadata["pdf"], json!(true));
    assert_eq!(output.metadata["pages"], json!(2));
    assert_eq!(output.metadata["pages_extracted"], json!(2));
    assert_eq!(output.metadata["pages_with_text"], json!(2));
    assert_eq!(output.metadata["pages_failed"], json!([]));
    let expected_chars = "T108_PDF_MARKER_7Q\nHello from page one\ncafé naïve résumé"
        .chars()
        .count()
        + "Second page marker: PAGE2_OK_42\nAnother line"
            .chars()
            .count();
    assert_eq!(
        output.metadata["extracted_chars"],
        json!(expected_chars),
        "extracted_chars counts page text only (no separators)"
    );
    assert_eq!(output.metadata["truncated"], json!(false));
    assert_eq!(output.metadata["offset_ignored"], json!(false));
    assert_eq!(output.metadata["pages_limit"], json!(200));
    assert_eq!(output.metadata["chars_limit"], json!(200000));
    assert!(!output.content.contains("truncated"));
    assert!(!output.content.contains("ignored"));

    // Permission is asked on the normalised logical target; PDF reads never
    // touch the edit tracker, LSP diagnostics or snapshots.
    assert_eq!(
        h.permissions.requests(),
        vec![(PermissionAction::Read, target)]
    );
    assert!(h.tracker.get(&path).is_none());
    assert!(lsp.calls().is_empty(), "PDFs are not LSP files");
    assert!(h.drain_events().is_empty());
    assert!(h.snapshots.calls().is_empty());
}

#[tokio::test]
async fn read_pdf_supports_tounicode_and_sniffs_magic_independently_of_extension() {
    let h = Harness::new(AgentMode::Build);
    let read = ReadTool::new();

    // Simple font + ToUnicode CMap: Greek, CJK and arrow characters that are
    // not in WinAnsi come through as real Unicode text.
    let unicode = PdfFixture::new()
        .unicode_cmap()
        .raw_page(b"BT /F1 12 Tf 1 0 0 1 72 720 Tm (\\001\\002 \\003 OK) Tj ET")
        .build();
    h.write_fixture("unicode.pdf", &unicode);
    let output = read_file(&h, "unicode.pdf").await;
    assert_eq!(output.content, "--- Page 1 ---\nα世 → OK\n");
    assert_eq!(
        output.metadata["extracted_chars"],
        json!("α世 → OK".chars().count())
    );
    assert!(output.images.is_empty());

    // Uncompressed content streams work as well.
    let plain = PdfFixture::new()
        .text_page(&["PLAIN_STREAM_PAGE_ONE"])
        .build();
    h.write_fixture("plain.pdf", &plain);
    let output = read_file(&h, "plain.pdf").await;
    assert_eq!(output.content, "--- Page 1 ---\nPLAIN_STREAM_PAGE_ONE\n");

    // Magic decides, not the extension: PDF bytes in .dat and .txt files are
    // still extracted as PDFs (mirrors T100 image sniffing, no mismatch error).
    let renamed = PdfFixture::new()
        .compressed()
        .text_page(&["SNIFFED_PDF_MARKER"])
        .build();
    for relative in ["payload.dat", "notes.txt"] {
        h.write_fixture(relative, &renamed);
        let output = read_file(&h, relative).await;
        assert!(
            output.content.contains("SNIFFED_PDF_MARKER"),
            "{relative}: {}",
            output.content
        );
        assert_eq!(output.metadata["pdf"], json!(true));
        assert_eq!(
            output.metadata["path"],
            json!(normalize_path(&h.root().join(relative)))
        );
    }

    // A .pdf extension without the magic header is a clear error (text, NUL
    // binary and empty bodies included), not a UTF-8/binary rejection.
    for (relative, body) in [
        ("text.pdf", b"just some text named pdf\n".as_slice()),
        ("binary.pdf", b"BM\x36\x00\x00\x00\x00".as_slice()),
        ("empty.pdf", b"".as_slice()),
    ] {
        h.write_fixture(relative, body);
        let message = expect_invalid_input(
            read.execute(json!({"path": relative}), &h.ctx)
                .await
                .expect_err("non-PDF .pdf rejected"),
        );
        let target = normalize_path(&h.root().join(relative));
        assert!(
            message.contains("has a .pdf extension but is not a PDF"),
            "{relative}: {message}"
        );
        assert!(message.contains(&target), "{relative}: {message}");
        assert!(h.tracker.get(&h.root().join(relative)).is_none());
    }

    // The header is only sniffed within the first 1024 bytes: a text file that
    // merely mentions %PDF- later keeps the unchanged line-numbered text path.
    let mut text = "x".repeat(1200);
    text.push_str("%PDF-1.7 is mentioned here\n");
    h.write_fixture("mentions.txt", &text);
    let output = read_file(&h, "mentions.txt").await;
    assert!(output.content.starts_with("1: xxx"), "text path unchanged");
    assert_eq!(output.metadata["total_lines"], json!(1));
    assert!(output.metadata.get("pdf").is_none());
}

#[tokio::test]
async fn read_pdf_ignores_offset_and_limit_with_a_note() {
    let h = Harness::new(AgentMode::Build);
    let bytes = PdfFixture::new()
        .compressed()
        .text_page(&["PAGE_ONE_TEXT"])
        .text_page(&["PAGE_TWO_TEXT"])
        .build();
    h.write_fixture("paged.pdf", &bytes);
    let read = ReadTool::new();

    let plain = read
        .execute(json!({"path": "paged.pdf"}), &h.ctx)
        .await
        .expect("plain pdf read");
    let paged = read
        .execute(
            json!({"path": "paged.pdf", "offset": 2, "limit": 1}),
            &h.ctx,
        )
        .await
        .expect("pdf read with offset/limit");

    assert!(paged.images.is_empty());
    assert!(
        paged.content.starts_with(&plain.content),
        "all pages are still returned: {}",
        paged.content
    );
    assert!(paged.content.contains("PAGE_ONE_TEXT"));
    assert!(paged.content.contains("PAGE_TWO_TEXT"));
    assert_eq!(plain.metadata["offset_ignored"], json!(false));
    assert_eq!(paged.metadata["offset_ignored"], json!(true));
    assert!(!plain.content.contains("offset and limit are ignored"));
    assert!(
        paged.content.contains(
            "[offset and limit are ignored for PDFs; extracted text is returned page by page]"
        ),
        "content: {}",
        paged.content
    );
    assert_eq!(paged.metadata["pages_extracted"], json!(2));
    assert_eq!(paged.truncated, plain.truncated);

    // Either argument alone is noted and leaves the whole extraction intact.
    let only_offset = read
        .execute(json!({"path": "paged.pdf", "offset": 2}), &h.ctx)
        .await
        .expect("offset only");
    assert_eq!(only_offset.metadata["offset_ignored"], json!(true));
    assert_eq!(only_offset.content, paged.content);
    let only_limit = read
        .execute(json!({"path": "paged.pdf", "limit": 1}), &h.ctx)
        .await
        .expect("limit only");
    assert_eq!(only_limit.metadata["offset_ignored"], json!(true));
    assert_eq!(only_limit.content, paged.content);

    // Zero values keep the existing validation errors before any file access.
    for args in [
        json!({"path": "paged.pdf", "offset": 0}),
        json!({"path": "paged.pdf", "limit": 0}),
    ] {
        let message = expect_invalid_input(
            read.execute(args, &h.ctx)
                .await
                .expect_err("zero offset/limit stays invalid"),
        );
        assert!(message.contains("positive integer"), "message: {message}");
    }
}

#[tokio::test]
async fn read_pdf_enforces_the_page_cap_and_reports_truncation() {
    let h = Harness::new(AgentMode::Build);
    let mut fixture = PdfFixture::new().compressed();
    for page in 1..=205 {
        fixture = fixture.owned_text_page(vec![format!("PAGE_{page}_MARKER")]);
    }
    let bytes = fixture.build();
    h.write_fixture("long.pdf", &bytes);
    let output = read_file(&h, "long.pdf").await;

    assert!(
        output.truncated,
        "page-cap truncation marks the tool result"
    );
    assert_eq!(output.metadata["pages"], json!(205));
    assert_eq!(output.metadata["pages_extracted"], json!(200));
    assert_eq!(output.metadata["pages_with_text"], json!(200));
    assert_eq!(output.metadata["pages_failed"], json!([]));
    assert_eq!(output.metadata["truncated"], json!(true));
    assert!(output.content.contains("--- Page 1 ---"));
    assert!(output.content.contains("--- Page 200 ---"));
    assert!(output.content.contains("PAGE_200_MARKER"));
    assert!(!output.content.contains("--- Page 201 ---"));
    assert!(!output.content.contains("PAGE_201_MARKER"));
    assert!(
        output
            .content
            .contains("[PDF text truncated: only the first 200 of 205 pages were extracted]"),
        "content tail: {}",
        &output.content[output.content.len().saturating_sub(300)..]
    );
    // Only the page cap applied (205 short pages are far below 200000 chars).
    assert!(!output.content.contains("extracted characters"));
    let extracted = output.metadata["extracted_chars"]
        .as_u64()
        .expect("extracted chars");
    assert!(extracted > 0 && extracted <= 200_000, "chars: {extracted}");
    assert!(h.tracker.get(&h.root().join("long.pdf")).is_none());
}

#[tokio::test]
async fn read_pdf_enforces_the_character_cap_and_reports_truncation() {
    let h = Harness::new(AgentMode::Build);
    let mut fixture = PdfFixture::new().compressed();
    for _ in 0..5 {
        fixture = fixture.owned_text_page(vec!["A".repeat(1000); 50]);
    }
    let bytes = fixture.build();
    h.write_fixture("huge-text.pdf", &bytes);
    let output = read_file(&h, "huge-text.pdf").await;

    assert!(output.truncated);
    assert_eq!(output.metadata["truncated"], json!(true));
    assert_eq!(output.metadata["pages"], json!(5));
    assert_eq!(
        output.metadata["pages_extracted"],
        json!(4),
        "the character cap lands inside page 4"
    );
    assert_eq!(output.metadata["pages_failed"], json!([]));
    assert_eq!(output.metadata["chars_limit"], json!(200_000));
    let extracted = output.metadata["extracted_chars"]
        .as_u64()
        .expect("extracted chars");
    assert!(
        (190_000..=200_000).contains(&extracted),
        "extracted_chars: {extracted}"
    );
    assert!(
        output.content.contains(
            "[PDF text truncated at 200000 extracted characters; later text was not extracted]"
        ),
        "content tail: {}",
        &output.content[output.content.len().saturating_sub(250)..]
    );
    assert!(!output.content.contains("--- Page 5 ---"));
    assert!(!output
        .content
        .contains("[PDF text truncated: only the first"));
    assert!(output.content.starts_with("--- Page 1 ---\nAAAA"));
    assert!(
        output.content.chars().count() < 210_000,
        "returned body stays bounded: {}",
        output.content.chars().count()
    );
    assert!(h.tracker.get(&h.root().join("huge-text.pdf")).is_none());
}

#[tokio::test]
async fn read_pdf_enforces_the_32_mib_cap_including_the_exact_boundary() {
    let h = Harness::new(AgentMode::Build);
    let cap = 32 * 1024 * 1024;
    assert_eq!(opencode_tools::read::MAX_READ_PDF_BYTES, cap);
    let fixture = PdfFixture::new()
        .compressed()
        .text_page(&["T108_CAP_MARKER_7Q"]);
    let exact = pdf_at_exact_size(&fixture, cap);
    assert_eq!(exact.len(), cap);
    h.write_fixture("exact-cap.pdf", &exact);
    let output = read_file(&h, "exact-cap.pdf").await;
    assert_eq!(output.content, "--- Page 1 ---\nT108_CAP_MARKER_7Q\n");
    assert!(!output.truncated);
    assert_eq!(output.metadata["pages"], json!(1));

    // One byte over the cap is rejected after the bounded read without
    // parsing, and the error reports the real file size on disk.
    let mut too_big = exact;
    too_big.push(b' ');
    h.write_fixture("too-big.pdf", &too_big);
    let message = expect_invalid_input(
        ReadTool::new()
            .execute(json!({"path": "too-big.pdf"}), &h.ctx)
            .await
            .expect_err("oversized PDF rejected"),
    );
    assert!(
        message.starts_with("PDF is too large to read (max 32 MiB): "),
        "message: {message}"
    );
    assert!(
        message.contains(&normalize_path(&h.root().join("too-big.pdf"))),
        "message: {message}"
    );
    assert!(message.contains("33554433 bytes"), "message: {message}");
    assert!(h.tracker.get(&h.root().join("too-big.pdf")).is_none());
    assert!(h.tracker.get(&h.root().join("exact-cap.pdf")).is_none());
}

#[tokio::test]
async fn read_pdf_rejects_encrypted_and_password_protected_files_cleanly() {
    let h = Harness::new(AgentMode::Build);
    let read = ReadTool::new();
    let cases = [
        ("user-password.pdf", PDF_ENCRYPTED_USER_B64),
        ("owner-password.pdf", PDF_ENCRYPTED_OWNER_B64),
    ];
    for (relative, base64) in cases {
        let bytes = opencode_core::decode_base64(base64).expect("decode encrypted PDF fixture");
        h.write_fixture(relative, &bytes);
        let target = normalize_path(&h.root().join(relative));
        let message = expect_invalid_input(
            read.execute(json!({"path": relative}), &h.ctx)
                .await
                .expect_err("encrypted PDF rejected"),
        );
        assert!(
            message.contains("PDF is encrypted or password-protected and cannot be read"),
            "{relative}: {message}"
        );
        assert!(message.contains(&target), "{relative}: {message}");
        assert!(
            message.contains("does not decrypt"),
            "{relative}: {message}"
        );
        assert!(
            !message.contains("T108_ENCRYPTED_MARKER_DO_NOT_LEAK"),
            "no plaintext leaks into the error: {message}"
        );
        assert!(h.tracker.get(&h.root().join(relative)).is_none());
    }
    assert_eq!(
        h.permissions.requests().len(),
        2,
        "the Read permission check runs before encryption is known"
    );
    assert!(h
        .permissions
        .requests()
        .iter()
        .all(|(action, _)| *action == PermissionAction::Read));
}

#[tokio::test]
async fn read_pdf_rejects_malformed_truncated_and_zero_page_files_cleanly() {
    let h = Harness::new(AgentMode::Build);
    let read = ReadTool::new();
    let multi = PdfFixture::new()
        .compressed()
        .text_page(&["TRUNCATED_PDF_MARKER"])
        .text_page(&["SECOND_PAGE"])
        .build();

    // Truncated in the middle: no usable xref/trailer.
    h.write_fixture("truncated.pdf", &multi[..multi.len() / 2]);
    let target = normalize_path(&h.root().join("truncated.pdf"));
    let message = expect_invalid_input(
        read.execute(json!({"path": "truncated.pdf"}), &h.ctx)
            .await
            .expect_err("truncated PDF rejected"),
    );
    assert!(
        message.contains("PDF could not be read (malformed or unsupported PDF)"),
        "{message}"
    );
    assert!(message.contains(&target), "{message}");
    assert!(!message.contains("TRUNCATED_PDF_MARKER"));

    // PDF header followed by garbage.
    let mut garbage = b"%PDF-1.7\n".to_vec();
    garbage.extend(std::iter::repeat_n(b'!', 200));
    h.write_fixture("garbage.pdf", &garbage);
    let message = expect_invalid_input(
        read.execute(json!({"path": "garbage.pdf"}), &h.ctx)
            .await
            .expect_err("garbage PDF rejected"),
    );
    assert!(
        message.contains("PDF could not be read (malformed or unsupported PDF)"),
        "{message}"
    );
    assert!(message.contains("garbage.pdf"), "{message}");

    // Well-formed PDF with a zero-page page tree.
    let zero = PdfFixture::new().build();
    assert!(
        zero.windows(b"/Count 0".len())
            .any(|window| window == b"/Count 0"),
        "fixture must be a zero-page PDF"
    );
    h.write_fixture("zero-pages.pdf", &zero);
    let target = normalize_path(&h.root().join("zero-pages.pdf"));
    let message = expect_invalid_input(
        read.execute(json!({"path": "zero-pages.pdf"}), &h.ctx)
            .await
            .expect_err("zero-page PDF rejected"),
    );
    assert_eq!(message, format!("PDF has no pages: {target}"));
    assert!(h.tracker.get(&h.root().join("zero-pages.pdf")).is_none());
}

#[tokio::test]
async fn read_pdf_reports_scanned_and_partially_unreadable_files_cleanly() {
    let h = Harness::new(AgentMode::Build);
    let read = ReadTool::new();

    // A valid PDF whose page only paints a rectangle (no text operators): the
    // clean "no extractable text" message says OCR is not supported.
    let scanned = PdfFixture::new()
        .raw_page(b"0 0 1 RG 72 72 200 100 re S")
        .build();
    h.write_fixture("scanned.pdf", &scanned);
    let target = normalize_path(&h.root().join("scanned.pdf"));
    let message = expect_invalid_input(
        read.execute(json!({"path": "scanned.pdf"}), &h.ctx)
            .await
            .expect_err("scanned PDF rejected"),
    );
    assert!(
        message.starts_with("No extractable text found in PDF: "),
        "{message}"
    );
    assert!(message.contains(&target), "{message}");
    assert!(message.contains("scanned or image-only"), "{message}");
    assert!(message.contains("does not perform OCR"), "{message}");

    // Two pages where the first lacks /MediaBox: pdf-extract panics on that
    // page; the panic is caught, the page is marked unreadable and the good
    // page is still returned with its text.
    let mixed = PdfFixture::new()
        .compressed()
        .no_media_box_page(&["PAGE_ONE_IS_UNREADABLE"])
        .text_page(&["GOOD_PAGE_2_MARKER"])
        .build();
    h.write_fixture("mixed.pdf", &mixed);
    let output = read_file(&h, "mixed.pdf").await;
    assert!(
        output.content.contains("--- Page 1 ---"),
        "content: {}",
        output.content
    );
    assert!(
        output
            .content
            .contains("[This page could not be extracted]"),
        "content: {}",
        output.content
    );
    assert!(!output.content.contains("PAGE_ONE_IS_UNREADABLE"));
    assert!(output.content.contains("--- Page 2 ---"));
    assert!(output.content.contains("GOOD_PAGE_2_MARKER"));
    assert_eq!(output.metadata["pages"], json!(2));
    assert_eq!(output.metadata["pages_extracted"], json!(2));
    assert_eq!(output.metadata["pages_with_text"], json!(1));
    assert_eq!(output.metadata["pages_failed"], json!([1]));
    assert_eq!(output.metadata["truncated"], json!(false));
    assert!(!output.truncated);
    assert!(h.tracker.get(&h.root().join("mixed.pdf")).is_none());

    // Every page failing is a clean malformed error (not a panic, not OCR).
    let broken = PdfFixture::new().no_media_box_page(&["UNREADABLE"]).build();
    h.write_fixture("all-broken.pdf", &broken);
    let target = normalize_path(&h.root().join("all-broken.pdf"));
    let message = expect_invalid_input(
        read.execute(json!({"path": "all-broken.pdf"}), &h.ctx)
            .await
            .expect_err("all pages unreadable"),
    );
    assert!(
        message.contains("PDF could not be read (malformed or unsupported PDF)"),
        "{message}"
    );
    assert!(message.contains(&target), "{message}");
    assert!(
        message.contains("no page text could be extracted (1 of 1 page(s) unreadable)"),
        "{message}"
    );
}

#[tokio::test]
async fn read_pdf_is_allowed_in_plan_and_explore_modes() {
    for mode in [AgentMode::Plan, AgentMode::Explore] {
        let h = Harness::new(mode);
        let path = h.write_fixture(
            "report.pdf",
            PdfFixture::new()
                .compressed()
                .text_page(&["MODE_PDF_MARKER"])
                .build(),
        );
        let output = read_file(&h, "report.pdf").await;
        assert!(output.content.contains("MODE_PDF_MARKER"), "mode {mode:?}");
        assert_eq!(output.metadata["pdf"], json!(true));
        let target = normalize_path(&path);
        assert_eq!(
            h.permissions.requests(),
            vec![(PermissionAction::Read, target)]
        );
        assert!(h.snapshots.calls().is_empty());
        assert!(h.tracker.get(&path).is_none());
    }
}

#[tokio::test]
async fn read_pdf_enforces_workspace_guard_and_read_permission() {
    let h = Harness::new(AgentMode::Build);
    let read = ReadTool::new();
    let pdf = || {
        PdfFixture::new()
            .compressed()
            .text_page(&["GUARDED_PDF_MARKER"])
            .build()
    };

    // Missing PDF → existing NotFound.
    let error = read
        .execute(json!({"path": "missing.pdf"}), &h.ctx)
        .await
        .expect_err("missing pdf");
    assert!(
        matches!(&error, ToolError::NotFound(target) if target.ends_with("missing.pdf")),
        "{error:?}"
    );

    // Outside-workspace absolute target is refused before the permission prompt.
    let outside = tempfile::tempdir().expect("outside tempdir");
    let outside_pdf = outside.path().join("outside.pdf");
    std::fs::write(&outside_pdf, pdf()).expect("write outside pdf");
    let before = h.permissions.requests().len();
    let error = read
        .execute(json!({"path": outside_pdf.to_string_lossy()}), &h.ctx)
        .await
        .expect_err("outside pdf refused");
    assert!(
        matches!(&error, ToolError::InvalidInput(message) if message.contains("resolves outside the workspace")),
        "{error:?}"
    );
    assert_eq!(
        h.permissions.requests().len(),
        before,
        "containment failures never reach the permission prompt"
    );

    // `..` traversal is refused the same way.
    let error = read
        .execute(json!({"path": "../outside.pdf"}), &h.ctx)
        .await
        .expect_err("traversal refused");
    assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");

    // A denied read permission keeps the exact PermissionDenied target and
    // never extracts or returns text.
    let path = h.write_fixture("secret.pdf", pdf());
    h.permissions.deny_target_containing("secret.pdf");
    let error = read
        .execute(json!({"path": "secret.pdf"}), &h.ctx)
        .await
        .expect_err("denied pdf read");
    assert_eq!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Read,
            target: normalize_path(&path),
        }
    );
    assert!(h.tracker.get(&path).is_none());
    assert!(h
        .permissions
        .requests()
        .iter()
        .all(|(action, _)| *action == PermissionAction::Read));
}

#[cfg(unix)]
#[tokio::test]
async fn read_pdf_rejects_symlink_escapes_and_keeps_logical_names_for_workspace_links() {
    use std::os::unix::fs::symlink;

    let h = Harness::new(AgentMode::Build);
    let outside = tempfile::tempdir().expect("outside tempdir");
    let outside_pdf = outside.path().join("outside.pdf");
    std::fs::write(
        &outside_pdf,
        PdfFixture::new()
            .compressed()
            .text_page(&["OUTSIDE_PDF_MARKER"])
            .build(),
    )
    .expect("write outside pdf");
    symlink(&outside_pdf, h.root().join("escape.pdf")).expect("create escaping symlink");

    let error = ReadTool::new()
        .execute(json!({"path": "escape.pdf"}), &h.ctx)
        .await
        .expect_err("symlink escape refused");
    assert!(
        matches!(&error, ToolError::InvalidInput(message) if message.contains("resolves outside the workspace")),
        "{error:?}"
    );
    assert!(
        h.permissions.requests().is_empty(),
        "a symlink escape is a containment failure, not a permission prompt"
    );

    // An in-workspace symlink is allowed: text comes from the real file while
    // the display path and permission target keep the logical link name.
    let real = h.write_fixture(
        "assets/real.pdf",
        PdfFixture::new()
            .compressed()
            .text_page(&["ALIAS_PDF_MARKER"])
            .build(),
    );
    let alias = h.root().join("alias.pdf");
    symlink(&real, &alias).expect("create workspace symlink");
    let output = read_file(&h, "alias.pdf").await;
    assert!(output.content.contains("ALIAS_PDF_MARKER"));
    let target = normalize_path(&alias);
    assert_eq!(output.metadata["path"], json!(target));
    assert_eq!(
        h.permissions.requests(),
        vec![(PermissionAction::Read, target)]
    );
    assert!(h.tracker.get(&alias).is_none());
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
async fn edit_accepts_opencode_field_names_and_rejects_conflicting_spellings() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("notes", "one one");
    read_file(&h, "notes").await;
    let mut args = json!({"path":"notes","oldString":"one","newString":"two","replaceAll":true});
    let output = EditTool::new().execute(args.clone(), &h.ctx).await.unwrap();
    assert_eq!(output.metadata["replacements"], 2);
    assert_eq!(h.read_fixture("notes"), "two two");
    args["old_string"] = json!("two");
    let error = EditTool::new().execute(args, &h.ctx).await.unwrap_err();
    assert!(matches!(error, ToolError::InvalidArguments(_)));
    assert_eq!(h.permissions.requests().len(), 2);
}

#[tokio::test]
async fn text_mutations_preserve_the_existing_utf8_bom_and_track_actual_bytes() {
    let h = Harness::new(AgentMode::Build);
    let path = h.write_fixture("notes", "\u{feff}first");
    for content in ["second", "\u{feff}second"] {
        let result = WriteTool::new()
            .execute(json!({"path":"notes","content":content}), &h.ctx)
            .await
            .unwrap();
        let bytes = "\u{feff}second".as_bytes();
        assert_eq!(h.read_fixture_bytes("notes"), bytes);
        assert_eq!(result.metadata["bytes"], bytes.len());
        assert_eq!(h.tracker.get(&path).unwrap().hash, hash_of(bytes));
    }
    EditTool::new()
        .execute(
            json!({"path":"notes","old_string":"\u{feff}second","new_string":"third"}),
            &h.ctx,
        )
        .await
        .unwrap();
    assert_eq!(h.read_fixture("notes"), "\u{feff}third");
    assert_eq!(
        h.tracker.get(&path).unwrap().hash,
        hash_of("\u{feff}third".as_bytes())
    );
}

#[tokio::test]
async fn text_mutations_refuse_changes_and_creations_during_snapshot() {
    for (tool, existed) in [
        (&EditTool::new() as &dyn Tool, true),
        (&WriteTool::new(), true),
        (&WriteTool::new(), false),
    ] {
        let h = Harness::new(AgentMode::Build);
        let path = h.resolve("notes");
        if existed {
            h.write_fixture("notes", "first");
            read_file(&h, "notes").await;
        }
        let original = h.tracker.get(&path);
        let changed = path.clone();
        *h.snapshots.before_return.lock().unwrap() = Some(Box::new(move || {
            std::fs::write(changed, "external").unwrap();
        }));
        let args = if tool.name() == "edit" {
            json!({"path":"notes","old_string":"first","new_string":"second"})
        } else {
            json!({"path":"notes","content":"second"})
        };
        let error = tool.execute(args, &h.ctx).await.unwrap_err();
        assert!(matches!(error, ToolError::StaleFile(_)), "{error:?}");
        assert_eq!(h.read_fixture("notes"), "external");
        assert_eq!(h.tracker.get(&path), original);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn text_mutations_recheck_parent_symlinks_after_snapshot() {
    for tool in [&WriteTool::new() as &dyn Tool, &EditTool::new()] {
        let h = Harness::new(AgentMode::Build);
        let other = TempDir::new().unwrap();
        let external = other.path().join("notes");
        std::fs::write(&external, "first").unwrap();
        h.write_fixture("folder/notes", "first");
        read_file(&h, "folder/notes").await;
        let parent = h.resolve("folder");
        let outside = other.path().to_owned();
        *h.snapshots.before_return.lock().unwrap() = Some(Box::new(move || {
            std::fs::rename(&parent, parent.with_extension("old")).unwrap();
            std::os::unix::fs::symlink(outside, &parent).unwrap();
        }));
        let args = if tool.name() == "edit" {
            json!({"path":"folder/notes","old_string":"first","new_string":"second"})
        } else {
            json!({"path":"folder/notes","content":"second"})
        };
        let error = tool.execute(args, &h.ctx).await.unwrap_err();
        assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");
        assert_eq!(std::fs::read_to_string(external).unwrap(), "first");
        assert_eq!(h.read_fixture("folder.old/notes"), "first");
    }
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
async fn edit_mixed_endings_align_retained_changed_and_inserted_lines() {
    let h = Harness::new(AgentMode::Build);
    let path = h.write_fixture(
        "mixed.txt",
        "prefix\r\nstart\r\ndrop\nkeep\r\nold\nanchor\nend\r\nsuffix",
    );
    read_file(&h, "mixed.txt").await;
    EditTool::new()
        .execute(
            json!({
                "path": "mixed.txt",
                "old_string": "start\ndrop\nkeep\nold\nanchor\nend\n",
                "new_string": "start\nkeep\nchanged\nanchor\nadded\nend\n"
            }),
            &h.ctx,
        )
        .await
        .expect("mixed-ending edit");
    // The region is tied, so only the inserted line adopts the file's CRLF.
    let expected = b"prefix\r\nstart\r\nkeep\r\nchanged\nanchor\nadded\r\nend\r\nsuffix";
    assert_eq!(h.read_fixture_bytes("mixed.txt"), expected);
    assert_eq!(h.tracker.get(&path).unwrap().hash, hash_of(expected));
}

#[tokio::test]
async fn edit_mixed_endings_replace_all_maps_each_region_independently() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("regions.txt", "αa\r\nb\ncδ\nαa\nb\r\ncδ");
    read_file(&h, "regions.txt").await;
    let output = EditTool::new()
        .execute(
            json!({
                "path": "regions.txt",
                "old_string": "a\nb\nc",
                "new_string": "A\nB\nC",
                "replace_all": true
            }),
            &h.ctx,
        )
        .await
        .expect("mixed-ending replace all");
    assert_eq!(output.metadata["replacements"], 2);
    assert_eq!(h.read_fixture("regions.txt"), "αA\r\nB\nCδ\nαA\nB\r\nCδ");
}

#[tokio::test]
async fn edit_newline_only_uses_exact_bytes_and_keeps_ambiguity_checks() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("convert.txt", "one\r\ntwo\nthree\r\n");
    read_file(&h, "convert.txt").await;
    let edit = EditTool::new();
    let strip = json!({"path": "convert.txt", "old_string": "\r", "new_string": ""});
    let err = edit.execute(strip.clone(), &h.ctx).await.unwrap_err();
    assert!(expect_invalid_input(err).contains("Found 2 matches"));
    assert!(h.snapshots.calls().is_empty());

    let add = json!({
        "path": "convert.txt", "old_string": "\n", "new_string": "\r\n", "replace_all": true
    });
    let output = edit.execute(add.clone(), &h.ctx).await.unwrap();
    assert_eq!(output.metadata["replacements"], 1);
    assert_eq!(
        h.read_fixture_bytes("convert.txt"),
        b"one\r\ntwo\r\nthree\r\n"
    );
    let err = edit.execute(add, &h.ctx).await.unwrap_err();
    assert!(expect_invalid_input(err).contains("Could not find old_string"));

    let exact = json!({
        "path": "convert.txt", "old_string": "one\r\ntwo", "new_string": "one\ntwo"
    });
    edit.execute(exact.clone(), &h.ctx).await.unwrap();
    assert_eq!(
        h.read_fixture_bytes("convert.txt"),
        b"one\ntwo\r\nthree\r\n"
    );
    let err = edit.execute(exact, &h.ctx).await.unwrap_err();
    assert!(expect_invalid_input(err).contains("Could not find old_string"));

    let mut strip = strip;
    strip["replace_all"] = json!(true);
    let output = edit.execute(strip, &h.ctx).await.unwrap();
    assert_eq!(output.metadata["replacements"], 2);
    assert_eq!(h.read_fixture_bytes("convert.txt"), b"one\ntwo\nthree\n");
    assert_eq!(h.snapshots.calls().len(), 3);
}

#[tokio::test]
async fn edit_miss_suggests_already_applied_without_echoing_file_contents() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture(
        "retry.txt",
        "private marker\r\nlet status = current();\r\nok\r\n",
    );
    read_file(&h, "retry.txt").await;
    let edit = EditTool::new();
    let args = json!({
        "path": "retry.txt",
        "old_string": "let status = previous();",
        "new_string": "let status = current();\nok"
    });
    let message = expect_invalid_input(edit.execute(args.clone(), &h.ctx).await.unwrap_err());
    assert!(message.contains("may already be applied"));
    assert!(!message.contains("private marker"));
    assert!(!message.contains("current()"));
    let short = json!({"path": "retry.txt", "old_string": "absent", "new_string": "ok"});
    let message = expect_invalid_input(edit.execute(short, &h.ctx).await.unwrap_err());
    assert!(!message.contains("already"));
    h.permissions.deny_target_containing("retry.txt");
    assert!(matches!(
        edit.execute(args, &h.ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    assert!(h.snapshots.calls().is_empty());
}

async fn remember_page(
    h: &Harness,
    args: serde_json::Value,
    pages: &opencode_tools::edit::ReadPages,
) {
    let secrets =
        opencode_tools::env_secrets::StaticEnvSecrets::from_pairs([("VARIABLE", "PRIVATE")]);
    ReadTool::execute_tracking_pages(args, &h.ctx, &secrets, Some(pages))
        .await
        .expect("explicit workspace read");
}

#[tokio::test]
async fn edit_uses_only_the_latest_read_page_for_ambiguous_matches() {
    let h = Harness::new(AgentMode::Build);
    let pages = opencode_tools::edit::ReadPages::default();
    let tool = EditTool::new().with_read_pages(pages.clone());
    for (file, source, needle, expected) in [
        (
            "exact",
            "key\r\nkey key\r\nPRIVATE key\r\nkey",
            "key",
            "2 (2 matches), 3",
        ),
        ("folded", "\"k\"\n“k”\r\n🥭“k” “k”\n“k”", "‘k’", ""),
        (
            "punctuation",
            "“k”\n“k”\r\n🥭“k” “k”\n“k”",
            "\"k\"",
            "2, 3 (2 matches)",
        ),
        ("trim", "  a\n  b\n  a\n  b\n  a\n  b\n", "a\nb", "3"),
        ("prefix", "\r\nkey\r\nkey\r\nkey", "\nkey", "2, 3"),
    ] {
        h.write_fixture(file, source);
        remember_page(&h, json!({"path":file,"offset":2,"limit":2}), &pages).await;
        let message = expect_invalid_input(
            tool.execute(
                json!({"path":file,"old_string":needle,"new_string":"value"}),
                &h.ctx,
            )
            .await
            .unwrap_err(),
        );
        if expected.is_empty() {
            assert!(!message.contains("Matches on"), "{message}");
        } else {
            assert!(
                message.ends_with(&format!("Matches on previously read lines: {expected}.")),
                "{message}"
            );
        }
        assert!(!message.contains("PRIVATE"));
        assert_eq!(h.read_fixture(file), source);
    }
    assert_eq!(h.permissions.requests().len(), 10);
    assert!(h.snapshots.calls().is_empty());
}

#[tokio::test]
async fn edit_miss_points_to_the_first_differing_read_line_without_file_text() {
    let h = Harness::new(AgentMode::Build);
    let pages = opencode_tools::edit::ReadPages::default();
    let tool = EditTool::new().with_read_pages(pages.clone());
    let file = "retry.txt";
    let source = "PRIVATE\nstart();\noldSetting = green;\nfinish();\nlast();\n";
    h.write_fixture(file, source);
    remember_page(&h, json!({"path":file}), &pages).await;
    for (old, relative, line) in [
        ("oldSettin = green;", 1, 3),
        (
            "start();\noldSetting = blue;\nfinish();\ndifferent();",
            2,
            3,
        ),
        (
            "\n\nstart();\noldSetting = blue;\nfinish();\ndifferent();\n\n",
            4,
            3,
        ),
        ("oldSettin = green;\nfinsh();", 1, 3),
    ] {
        let message = expect_invalid_input(
            tool.execute(
                json!({"path":file,"old_string":old,"new_string":"new"}),
                &h.ctx,
            )
            .await
            .unwrap_err(),
        );
        assert!(
            message.contains(&format!(
                "old_string line {relative} with previously read line {line}."
            )),
            "{message}"
        );
        assert!(
            message.contains(&format!("offset={line} and limit=1")),
            "{message}"
        );
        assert!(!message.contains("PRIVATE") && !message.contains("green"));
    }
    for old in ["no match", "\n\n\n\n", "z"] {
        let message = expect_invalid_input(
            tool.execute(
                json!({"path":file,"old_string":old,"new_string":"new"}),
                &h.ctx,
            )
            .await
            .unwrap_err(),
        );
        assert!(!message.contains("previously read"), "{message}");
    }
    assert_eq!(h.read_fixture(file), source);
    assert!(h.snapshots.calls().is_empty());
}

#[tokio::test]
async fn edit_hints_expire_with_owner_page_fingerprint_or_read_permission() {
    use opencode_tools::edit::ReadPages;
    struct NoRead;
    #[async_trait]
    impl PermissionRequester for NoRead {
        fn is_explicitly_denied(&self, action: PermissionAction, _target: &str) -> bool {
            action == PermissionAction::Read
        }
        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            assert_eq!(request.action, PermissionAction::Edit);
            Ok(PermissionDecision::Allow)
        }
    }

    let h = Harness::new(AgentMode::Build);
    let pages = ReadPages::default();
    let tool = EditTool::new().with_read_pages(pages.clone());
    let path = "rows.txt";
    let original = "key\nkey\nPRIVATE";
    let file = h.write_fixture(path, original);
    let args = json!({"path":path,"old_string":"key","new_string":"x"});
    let failure = |err| expect_invalid_input(err).contains("previously read");
    read_file(&h, path).await;
    assert!(!failure(
        tool.execute(args.clone(), &h.ctx).await.unwrap_err()
    ));
    remember_page(&h, json!({"path":path}), &pages).await;
    assert!(failure(
        tool.execute(args.clone(), &h.ctx).await.unwrap_err()
    ));
    let mut other = h.ctx.clone();
    other.session_id = Uuid::new_v4();
    assert!(!failure(
        tool.execute(args.clone(), &other).await.unwrap_err()
    ));
    other = h.ctx.clone();
    other.permission_requester = Arc::new(NoRead);
    assert!(!failure(
        tool.execute(args.clone(), &other).await.unwrap_err()
    ));
    remember_page(&h, json!({"path":path,"offset":3}), &pages).await;
    assert!(!failure(
        tool.execute(args.clone(), &h.ctx).await.unwrap_err()
    ));
    remember_page(&h, json!({"path":path}), &pages).await;
    std::fs::write(&file, "key\nkey\nmore").unwrap();
    assert!(matches!(
        tool.execute(args.clone(), &h.ctx).await,
        Err(ToolError::StaleFile(_))
    ));
    read_file(&h, path).await;
    assert!(!failure(
        tool.execute(args.clone(), &h.ctx).await.unwrap_err()
    ));

    // A long omitted line and a redacted single-column read do not count
    // as a read of the corresponding source lines.
    std::fs::write(&file, format!("key\nkey\n{}", "x".repeat(90_000))).unwrap();
    remember_page(&h, json!({"path":path}), &pages).await;
    remember_page(&h, json!({"path":path,"offset":1,"column":1}), &pages).await;
    assert!(!failure(tool.execute(args, &h.ctx).await.unwrap_err()));
    h.write_fixture(".env", "key\nkey\n");
    remember_page(&h, json!({"path":".env"}), &pages).await;
    let sensitive = json!({"path":".env","old_string":"key","new_string":"x"});
    assert!(!failure(tool.execute(sensitive, &h.ctx).await.unwrap_err()));
    assert!(h.snapshots.calls().is_empty());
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
async fn deleting_a_file_records_an_indented_patch_that_can_be_replayed_and_reversed() {
    for (before, removed, range) in [
        (
            "        return value\n    end\n",
            "-        return value\n-    end\n",
            "1,2",
        ),
        (
            "\tfirst\r\n\t\té 🛠️ \r\n\t  \r\n",
            "-\tfirst\r\n-\t\té 🛠️ \r\n-\t  \r\n",
            "1,3",
        ),
        (
            "\u{feff}  α\n  --- x\r\n  ++",
            "-\u{feff}  α\n-  --- x\r\n-  ++\n\\ No newline at end of file\n",
            "1,3",
        ),
        (
            "    \n\n\t",
            "-    \n-\n-\t\n\\ No newline at end of file\n",
            "1,3",
        ),
        ("    last", "-    last\n\\ No newline at end of file\n", "1"),
    ] {
        let h = Harness::new(AgentMode::Build);
        let path = h.write_fixture("example", before);
        let tool = ApplyPatchTool::new();
        let patch = "*** Begin Patch\n*** Delete File: example\n*** End Patch";
        let result = tool
            .execute(json!({"patchText":patch}), &h.ctx)
            .await
            .unwrap();
        let recorded = result.diff.unwrap();
        assert_eq!(
            recorded,
            format!("--- a/example\n+++ /dev/null\n@@ -{range} +0,0 @@\n{removed}")
        );
        assert!(!result.truncated && !h.exists("example"));
        assert!(h.tracker.get(&path).is_none());
        assert_eq!(
            h.permissions.requests(),
            [(PermissionAction::Edit, normalize_path(&path))]
        );
        assert_eq!(
            h.snapshots.calls()[0].observed,
            vec![Some(before.as_bytes().to_vec())]
        );
        assert!(h.permissions.previews.lock().unwrap()[0]
            .as_deref()
            .unwrap()
            .contains("Delete example"));

        // Invert the recorded hunk alone. Neither the file nor the snapshot
        // supplies text to the restoration patch.
        let mut restore = format!("--- /dev/null\n+++ b/example\n@@ -0,0 +{range} @@\n");
        for row in recorded.split_inclusive('\n').skip(3) {
            if let Some(text) = row.strip_prefix('-') {
                restore.push('+');
                restore.push_str(text);
            } else {
                restore.push_str(row);
            }
        }
        tool.execute(json!({"patch":restore}), &h.ctx)
            .await
            .unwrap();
        assert_eq!(h.read_fixture_bytes("example"), before.as_bytes());
        let replay = tool
            .execute(json!({"patch":recorded}), &h.ctx)
            .await
            .unwrap();
        assert!(!h.exists("example"));
        assert_eq!(replay.diff.as_deref(), Some(recorded.as_str()));
    }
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

#[cfg(unix)]
#[tokio::test]
async fn direct_access_through_aliases_respects_parent_and_file_denials_before_prompt() {
    use opencode_core::permission::engine::{PermissionEngine, PermissionMode};
    use opencode_core::permission::{PermissionEffect, PermissionRule, PermissionScope};
    use std::os::unix::fs::symlink;
    let mut h = Harness::new(AgentMode::Build);
    h.write_fixture("private/notes", "first\n");
    symlink("private", h.resolve("alias")).unwrap();
    symlink("private/notes", h.resolve("link")).unwrap();
    let denied = h.resolve("private").canonicalize().unwrap();
    h.ctx.permission_requester = Arc::new(
        PermissionEngine::new(
            h.ctx.events.clone(),
            [PermissionAction::Read, PermissionAction::Edit]
                .into_iter()
                .map(|action| PermissionRule {
                    action,
                    pattern: globset::escape(&normalize_path(&denied)),
                    scope: PermissionScope::Global,
                    effect: PermissionEffect::Deny,
                }),
            PermissionMode::Interactive,
        )
        .unwrap(),
    );
    for (tool, args) in [
        (&ReadTool::for_agent() as &dyn Tool, json!({"path":"link"})),
        (&ReadTool::new(), json!({"path":"alias/notes"})),
        (&ReadTool::for_agent(), json!({"path":"private/notes"})),
        (
            &EditTool::new(),
            json!({"path":"link","old_string":"first","new_string":"second"}),
        ),
        (
            &WriteTool::new(),
            json!({"path":"alias/missing/new","content":"no"}),
        ),
        (
            &ApplyPatchTool::new(),
            json!({"patch":"*** Begin Patch\n*** Add File: alias/new\n+no\n*** End Patch"}),
        ),
    ] {
        let error = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            tool.execute(args, &h.ctx),
        )
        .await
        .expect("denied physical path must not prompt")
        .unwrap_err();
        assert_eq!(
            error,
            ToolError::PermissionDenied {
                action: tool.permission_action().unwrap(),
                target: normalize_path(&denied),
            }
        );
    }
    assert!(h.drain_events().is_empty());
    assert!(h.snapshots.calls().is_empty());
    assert!(!h.exists("private/missing") && !h.exists("private/new"));
    assert_eq!(h.read_fixture("private/notes"), "first\n");
}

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

#[tokio::test]
async fn agent_read_pages_reconstruct_every_line_within_both_runner_caps() {
    use opencode_core::agent::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
    let h = Harness::new(AgentMode::Explore);
    let text = (1..=620)
        .map(|i| {
            let width = if (250..=320).contains(&i) { 1024 } else { 3 };
            format!("{i} {}\r\n", "界".repeat(width))
        })
        .collect::<String>();
    let path = h.write_fixture("many.txt", &text);
    let mut offset = 1usize;
    let mut result = Vec::new();
    let mut pages = 0;
    loop {
        let page = ReadTool::for_agent()
            .execute(
                json!({"path":"many.txt", "offset":offset, "limit":5000}),
                &h.ctx,
            )
            .await
            .unwrap();
        assert!(page.content.len() <= MAX_TOOL_OUTPUT_BYTES);
        assert!(page.content.lines().count() <= MAX_TOOL_OUTPUT_LINES);
        let count = page.metadata["lines_returned"].as_u64().unwrap() as usize;
        assert!(count > 0);
        result.extend(page.content.lines().take(count).map(str::to_owned));
        pages += 1;
        if !page.truncated {
            break;
        }
        offset += count;
        assert_eq!(page.metadata["next_offset"], offset);
        assert!(page
            .content
            .ends_with(&format!("Continue with offset={offset}]\n")));
        assert!(offset <= 620);
    }
    assert!(pages > 4);
    assert_eq!(
        result,
        text.lines()
            .enumerate()
            .map(|(i, line)| format!("{}: {line}", i + 1))
            .collect::<Vec<_>>()
    );
    assert_eq!(h.tracker.get(&path).unwrap().hash, hash_of(text.as_bytes()));
}

#[tokio::test]
async fn agent_read_tail_handles_crlf_blank_lines_and_past_eof() {
    let h = Harness::new(AgentMode::Plan);
    let read = ReadTool::for_agent();
    for body in ["one\r\n\r\nthree", "one\r\n\r\nthree\r\n"] {
        h.write_fixture("demo", body);
        let page = read
            .execute(json!({"path":"demo","offset":-2}), &h.ctx)
            .await
            .unwrap();
        assert_eq!(page.content, "2: \n3: three\n");
        assert_eq!(page.metadata["offset"], 2);
        assert!(!page.truncated);
        let first = read
            .execute(json!({"path":"demo","offset":i64::MIN,"limit":1}), &h.ctx)
            .await
            .unwrap();
        assert_eq!(
            first.content,
            "1: one\n[3 lines total. Continue with offset=2]\n"
        );
        let past = read
            .execute(json!({"path":"demo","offset":4}), &h.ctx)
            .await
            .unwrap();
        assert_eq!(past.content, "[End of file. 3 lines total.]\n");
    }
    h.write_fixture("empty", "");
    let empty = read
        .execute(json!({"path":"empty","offset":-1}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(empty.metadata["total_lines"], 0);
    assert!(!empty.truncated);
    assert!(read
        .execute(json!({"path":"empty","offset":0}), &h.ctx)
        .await
        .is_err());
}

#[tokio::test]
async fn agent_read_large_lines_and_split_utf8_keep_following_lines_and_stale_guard() {
    let h = Harness::new(AgentMode::Build);
    // The first 1024 bytes end inside a four-byte Unicode scalar.
    let body = format!(
        "{}🚀\r\n{}\nedit me\nfinal",
        "a".repeat(1023),
        "🚀".repeat(1_100_000)
    );
    let path = h.write_fixture("big", &body);
    let page = ReadTool::for_agent()
        .execute(json!({"path":"big","limit":3}), &h.ctx)
        .await
        .unwrap();
    assert!(page
        .content
        .contains("🚀\n2: [line too long for one page, omitted]\n3: edit me\n"));
    assert_eq!(page.metadata["lines_omitted"], 1);
    assert_eq!(page.metadata["next_offset"], 4);
    assert_eq!(h.tracker.get(&path).unwrap().hash, hash_of(body.as_bytes()));
    h.write_fixture("big", format!("{body} changed"));
    let err = EditTool::new()
        .execute(
            json!({"path":"big","old_string":"edit me","new_string":"edited"}),
            &h.ctx,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::StaleFile(_)));
    assert!(h.snapshots.calls().is_empty());
}

#[tokio::test]
async fn agent_read_checks_invalid_bytes_beyond_the_page_and_respects_cancel() {
    let h = Harness::new(AgentMode::Build);
    let read = ReadTool::for_agent();
    for invalid in [&[0_u8][..], &[0xff], &[0xf0, 0x9f]] {
        let mut data = "abc\n".repeat(20000).into_bytes();
        data.extend_from_slice(invalid);
        let path = h.write_fixture("bad", data);
        let result = read.execute(json!({"path":"bad","limit":1}), &h.ctx).await;
        assert!(matches!(result, Err(ToolError::InvalidInput(_))));
        assert!(h.tracker.get(&path).is_none());
    }
    let path = h.write_fixture("valid", "ok");
    h.ctx.cancel.cancel();
    assert!(matches!(
        read.execute(json!({"path":"valid"}), &h.ctx).await,
        Err(ToolError::Cancelled)
    ));
    assert!(h.tracker.get(&path).is_none());
}

#[tokio::test]
async fn agent_zero_offset_directory_returns_the_first_real_page() {
    let h = Harness::new(AgentMode::Plan);
    let read = ReadTool::for_agent();
    h.write_fixture("src/index.ts", "one");
    h.write_fixture("src/zzz.ts", "two");
    let first = read
        .execute(json!({"path":"src","offset":0,"limit":1}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(
        first.content,
        "index.ts\n[2 entries total. Continue with offset=2]\n"
    );
    assert_eq!(first.metadata["offset"], 1);
    assert_eq!(first.metadata["entries_returned"], 1);
    assert_eq!(first.metadata["next_offset"], 2);
    assert_eq!(first.metadata["total_entries"], 2);
    assert!(first.truncated);
    assert_eq!(
        h.permissions.requests(),
        vec![(PermissionAction::Read, normalize_path(&h.resolve("src")))]
    );
    assert!(h.tracker.get(&h.resolve("src")).is_none());
    let last = read
        .execute(
            json!({"path":"src","offset":first.metadata["next_offset"],"limit":1}),
            &h.ctx,
        )
        .await
        .unwrap();
    assert_eq!(last.content, "zzz.ts\n");
    assert!(!last.truncated);
    std::fs::create_dir(h.root().join("empty")).unwrap();
    let empty = read
        .execute(json!({"path":"empty","offset":0}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(empty.content, "[End of directory. 0 entries total.]\n");
    assert_eq!(empty.metadata["offset"], 1);
    assert!(!empty.truncated);
    let schema = &read.definition().parameters["properties"]["offset"];
    assert_eq!(schema["type"], "integer");
    assert!(schema.get("minimum").is_none());
    assert!(schema["description"]
        .as_str()
        .unwrap()
        .contains("Zero starts a directory"));
    assert_eq!(
        ReadTool::new().definition().parameters["properties"]["offset"]["minimum"],
        1
    );
}

#[tokio::test]
async fn agent_zero_offset_never_recovers_a_missing_path_or_prompts_for_a_file() {
    let h = Harness::new(AgentMode::Build);
    let read = ReadTool::for_agent();
    h.write_fixture("notes/Ian’s.txt", "ordinary text");
    h.write_fixture("notes/image.png", b"\x89PNG\r\n\x1a\n");
    h.write_fixture("notes/paper.pdf", b"%PDF-1.2");
    #[cfg(unix)]
    {
        for name in ["history:/search", "output:/x", "skill:/x"] {
            h.write_fixture(&format!("{name}/private.txt"), "never listed");
        }
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), h.root().join("escape")).unwrap();
        assert!(read
            .execute(json!({"path":"escape","offset":0}), &h.ctx)
            .await
            .is_err());
    }
    for path in [
        "notes/Ian's.txt",
        "notes/Ian’s.txt",
        "notes/image.png",
        "notes/paper.pdf",
        "missing",
        "history://search",
        "output://x",
        "skill://x",
    ] {
        let err = read
            .execute(json!({"path":path,"offset":0}), &h.ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, ToolError::InvalidInput(_)));
        assert!(!err.to_string().contains("Ian"));
        assert!(h.tracker.get(&h.resolve(path)).is_none());
    }
    for input in [
        json!({"path":"notes","offset":0,"pages":"1"}),
        json!({"path":"notes","offset":0,"native_pdf":false}),
        json!({"path":"notes","offset":0,"limit":0}),
    ] {
        assert!(read.execute(input, &h.ctx).await.is_err());
    }
    assert!(ReadTool::new()
        .execute(json!({"path":"notes","offset":0}), &h.ctx)
        .await
        .is_err());
    h.ctx.cancel.cancel();
    assert!(matches!(
        read.execute(json!({"path":"notes","offset":0}), &h.ctx)
            .await,
        Err(ToolError::Cancelled)
    ));
    assert!(h.permissions.requests().is_empty());
}

#[tokio::test]
async fn agent_zero_offset_checks_approval_and_rejects_stale_directories() {
    struct Replace {
        dir: PathBuf,
        action: &'static str,
        called: AtomicBool,
        cancel: CancellationToken,
    }
    #[async_trait]
    impl PermissionRequester for Replace {
        fn is_explicitly_denied(&self, _: PermissionAction, target: &str) -> bool {
            (self.action == "deny" && target.ends_with("src")) || target.ends_with("hidden.txt")
        }
        async fn request(
            &self,
            req: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            assert_eq!(req.action, PermissionAction::Read);
            assert_eq!(req.target, normalize_path(&self.dir));
            assert!(!self.called.swap(true, Ordering::SeqCst));
            match self.action {
                "cancel" => self.cancel.cancel(),
                "deny" => panic!("a pre-denied zero offset must not prompt"),
                "refuse" => return Ok(PermissionDecision::Deny),
                "allow" => {}
                action => {
                    std::fs::rename(&self.dir, self.dir.with_extension("old")).unwrap();
                    if action == "file" {
                        std::fs::write(&self.dir, "replacement").unwrap();
                    } else if action == "directory" {
                        std::fs::create_dir(&self.dir).unwrap();
                        std::fs::write(self.dir.join("new.txt"), "replacement").unwrap();
                    }
                }
            }
            Ok(PermissionDecision::Allow)
        }
    }
    for action in [
        "allow",
        "deny",
        "refuse",
        "cancel",
        "file",
        "directory",
        "missing",
    ] {
        let mut h = Harness::new(AgentMode::Explore);
        h.write_fixture("src/hidden.txt", "hidden");
        h.write_fixture("src/visible.txt", "visible");
        let guard = Arc::new(Replace {
            dir: h.resolve("src"),
            action,
            called: AtomicBool::new(false),
            cancel: h.ctx.cancel.clone(),
        });
        h.ctx.permission_requester = guard.clone();
        let result = ReadTool::for_agent()
            .execute(json!({"path":"src","offset":0}), &h.ctx)
            .await;
        assert_eq!(guard.called.load(Ordering::SeqCst), action != "deny");
        match action {
            "allow" => assert_eq!(result.unwrap().content, "visible.txt\n"),
            "cancel" => assert!(matches!(result, Err(ToolError::Cancelled))),
            "deny" | "refuse" => {
                let err = result.unwrap_err().to_string();
                assert!(
                    !err.contains("hidden.txt")
                        && !err.contains("visible.txt")
                        && !err.contains("directory")
                );
            }
            _ => assert!(matches!(result, Err(ToolError::StaleFile(_)))),
        }
        assert!(h.tracker.get(&guard.dir).is_none());
    }
}

#[tokio::test]
async fn agent_read_directory_is_sorted_paged_and_permission_checked() {
    let h = Harness::new(AgentMode::Plan);
    let read = ReadTool::for_agent();
    h.write_fixture("src/z.txt", "z");
    h.write_fixture("src/b/child.txt", "b");
    h.write_fixture("src/a.txt", "a");
    let first = read
        .execute(json!({"path":"src","limit":2}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(
        first.content,
        "a.txt\nb/\n[3 entries total. Continue with offset=3]\n"
    );
    assert_eq!(first.metadata["next_offset"], 3);
    let last = read
        .execute(json!({"path":"src","offset":3}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(last.content, "z.txt\n");
    assert!(!last.truncated);
    assert!(h.tracker.get(&h.resolve("src")).is_none());
    assert!(matches!(
        read.execute(json!({"path":"src","offset":-1}), &h.ctx)
            .await,
        Err(ToolError::InvalidInput(_))
    ));
    h.permissions.deny_target_containing("src");
    assert!(matches!(
        read.execute(json!({"path":"src"}), &h.ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn agent_read_directory_never_follows_escaping_links() {
    let h = Harness::new(AgentMode::Explore);
    let other = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(other.path(), h.root().join("escape")).unwrap();
    let read = ReadTool::for_agent();
    assert!(read
        .execute(json!({"path":"escape"}), &h.ctx)
        .await
        .is_err());
    assert!(h.permissions.requests().is_empty());
    let page = read.execute(json!({"path":"."}), &h.ctx).await.unwrap();
    assert_eq!(page.metadata["total_entries"], 0);
    assert!(!page.content.contains("escape"));
}

#[tokio::test]
async fn corrected_read_with_guidance_keeps_contiguous_numbered_pages() {
    use opencode_core::agent::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
    use opencode_tools::read::instructions;
    let h = Harness::new(AgentMode::Explore);
    let path = "notes/Ian's.txt";
    h.write_fixture("notes/AGENTS.md", "Rule.");
    h.write_fixture("notes/Ian’s.txt", "row🌿\n".repeat(300));
    for start in [1, -289] {
        let mut next = if start == 1 { 1 } else { 12 };
        let mut offset = start;
        let mut claimed = false;
        for _ in 0..2 {
            let mut output = ReadTool::for_agent()
                .execute(json!({"path":path,"offset":offset}), &h.ctx)
                .await
                .unwrap();
            instructions::attach(&h.ctx, &mut output, |_| {
                !std::mem::replace(&mut claimed, true)
            })
            .await
            .unwrap();
            assert!(output.content.len() <= MAX_TOOL_OUTPUT_BYTES);
            assert!(output.content.lines().count() <= MAX_TOOL_OUTPUT_LINES);
            assert_eq!(
                output
                    .content
                    .matches("[Read matching workspace path \"notes/Ian’s.txt\"]")
                    .count(),
                1
            );
            assert_eq!(output.metadata["total_lines"], 300);
            assert!(output.metadata.get("read_page_layout").is_none());
            assert_eq!(output.metadata["offset"], next);
            let first = next;
            for row in output
                .content
                .lines()
                .filter(|line| line.ends_with(": row🌿"))
            {
                assert_eq!(row, format!("{next}: row🌿"));
                next += 1;
            }
            assert_eq!(output.metadata["lines_returned"], next - first);
            assert_eq!(output.metadata["lines_omitted"], 0);
            if next <= 300 {
                assert_eq!(next, first + 194);
                assert!(output.truncated && output.content.contains("Rule."));
                assert_eq!(output.metadata["next_offset"], next);
                assert!(output.content.ends_with(&format!("offset={next}]\n")));
                offset = next;
            } else {
                assert!(!output.truncated && !output.content.contains("Rule."));
                assert!(output.metadata.get("next_offset").is_none());
            }
        }
        assert_eq!(next, 301);
    }
    // Every correction independently authorizes the requested spelling,
    // the parent listing and the actual file. Guidance is asked once.
    let fixture = [
        path,
        "notes",
        "notes/Ian’s.txt",
        "notes/AGENTS.md",
        path,
        "notes",
        "notes/Ian’s.txt",
    ]
    .map(|name| {
        // Ordinary guidance keeps its canonical permission target even
        // where the temporary workspace has a platform-specific prefix.
        let file = h.resolve(name);
        let target = if name == "notes/AGENTS.md" {
            file.canonicalize().unwrap()
        } else {
            file
        };
        (PermissionAction::Read, normalize_path(&target))
    });
    assert_eq!(
        h.permissions.requests(),
        [fixture.clone(), fixture].concat()
    );
}

#[tokio::test]
async fn corrected_read_with_guidance_respects_denial_and_cancellation() {
    use opencode_tools::read::instructions;
    let h = Harness::new(AgentMode::Explore);
    h.write_fixture("notes/AGENTS.md", "DENIED");
    h.write_fixture("notes/Ian’s.txt", "row\n".repeat(300));
    let mut out = ReadTool::for_agent()
        .execute(json!({"path":"notes/Ian's.txt"}), &h.ctx)
        .await
        .unwrap();
    let original = out.content.clone();
    let requests = h.permissions.requests().len();
    h.permissions.deny_target_containing("notes/AGENTS.md");
    instructions::attach(&h.ctx, &mut out, |_| true)
        .await
        .unwrap();
    assert_eq!(h.permissions.requests().len(), requests + 1);
    assert_eq!(out.content, original);
    assert_eq!(out.metadata["next_offset"], 199);
    assert!(out.metadata.get("read_page_layout").is_none());
    h.ctx.cancel.cancel();
    assert!(matches!(
        instructions::attach(&h.ctx, &mut out, |_| true).await,
        Err(ToolError::Cancelled)
    ));
    assert_eq!(h.permissions.requests().len(), requests + 1);
    assert_eq!(out.content, original);
}

#[tokio::test]
async fn corrected_read_with_guidance_uses_the_actual_byte_boundary_even_with_no_fitting_row() {
    use opencode_core::agent::MAX_TOOL_OUTPUT_BYTES;
    use opencode_tools::read::instructions;
    let h = Harness::new(AgentMode::Build);
    let path = "notes/Ian's.txt";
    h.write_fixture("notes/AGENTS.md", "g".repeat(4_000));
    for leading in ["", "[line too long for one page, omitted]\n"] {
        let kept = usize::from(!leading.is_empty());
        let wide = "🌿".repeat(7700);
        h.write_fixture(
            "notes/Ian’s.txt",
            format!(
                "{leading}{wide}\n{}\nend\n",
                "y".repeat(MAX_TOOL_OUTPUT_BYTES)
            ),
        );
        let mut page = ReadTool::for_agent()
            .execute(json!({"path":path}), &h.ctx)
            .await
            .unwrap();
        assert_eq!(page.metadata["lines_omitted"], 1);
        instructions::attach(&h.ctx, &mut page, |_| true)
            .await
            .unwrap();
        assert!(page.content.len() <= MAX_TOOL_OUTPUT_BYTES);
        assert!(page
            .content
            .contains("[Read matching workspace path \"notes/Ian’s.txt\"]"));
        assert!(!page.content.contains('🌿'));
        assert_eq!(page.metadata["lines_returned"], kept);
        assert_eq!(page.metadata["lines_omitted"], 0);
        assert_eq!(page.metadata["next_offset"], kept + 1);
        assert_eq!(page.metadata["total_lines"], kept + 3);
        assert!(page.truncated);
        assert_eq!(
            page.content
                .contains("1: [line too long for one page, omitted]"),
            kept == 1
        );
        let mut next = ReadTool::for_agent()
            .execute(json!({"path":path,"offset":kept+1}), &h.ctx)
            .await
            .unwrap();
        instructions::attach(&h.ctx, &mut next, |_| false)
            .await
            .unwrap();
        assert!(next.content.contains(&format!("{}: {wide}\n", kept + 1)));
        assert_eq!(next.metadata["lines_omitted"], 1);
        assert!(next.content.ends_with(&format!("{}: end\n", kept + 3)));
    }
}

#[tokio::test]
async fn directory_guidance_is_scoped_permission_checked_and_preserves_read_paging() {
    use opencode_tools::read::instructions;
    let h = Harness::new(AgentMode::Explore);
    h.write_fixture("AGENTS.md", "ALREADY_INCLUDED");
    h.write_fixture("pkg/AGENTS.md", "parent guidance");
    h.write_fixture("pkg/CLAUDE.md", "LOWER_PRIORITY");
    h.write_fixture("pkg/sub/CLAUDE.md", "specific guidance");
    h.write_fixture("pkg/sub/src.rs", "example\n".repeat(240));
    let mut output = ReadTool::for_agent()
        .execute(json!({"path":"pkg/sub/src.rs"}), &h.ctx)
        .await
        .unwrap();
    instructions::attach(&h.ctx, &mut output, |_| true)
        .await
        .unwrap();
    let body = &output.content;
    assert!(body.find("parent guidance").unwrap() < body.find("specific guidance").unwrap());
    assert!(!body.contains("ALREADY_INCLUDED") && !body.contains("LOWER_PRIORITY"));
    assert!(body.lines().count() <= 200 && body.len() <= 32768);
    let count = body
        .lines()
        .filter(|line| line.ends_with(": example"))
        .count();
    assert_eq!(output.metadata["next_offset"], count + 1);
    assert!(body.ends_with(&format!("offset={}]\n", count + 1)));
    assert_eq!(h.permissions.requests().len(), 3);
    h.permissions.deny_target_containing("pkg/AGENTS.md");
    let mut second = ReadTool::for_agent()
        .execute(json!({"path":"pkg/sub"}), &h.ctx)
        .await
        .unwrap();
    instructions::attach(&h.ctx, &mut second, |_| true)
        .await
        .unwrap();
    assert!(
        !second.content.contains("parent guidance") && !second.content.contains("LOWER_PRIORITY")
    );
    assert!(second.content.contains("specific guidance"));
    assert!(second.content.contains("src.rs"));
}

#[cfg(unix)]
#[tokio::test]
async fn directory_guidance_refuses_symlinks_and_ignores_unreadable_content() {
    let h = Harness::new(AgentMode::Plan);
    let other = tempfile::tempdir().unwrap();
    std::fs::write(other.path().join("outside"), "UNSAFE").unwrap();
    h.write_fixture("pkg/sub/source", "ok");
    std::os::unix::fs::symlink(other.path().join("outside"), h.resolve("pkg/AGENTS.md")).unwrap();
    h.write_fixture("pkg/sub/AGENTS.md", [0xff, 0x00]);
    let mut output = ReadTool::for_agent()
        .execute(json!({"path":"pkg/sub/source"}), &h.ctx)
        .await
        .unwrap();
    opencode_tools::read::instructions::attach(&h.ctx, &mut output, |_| true)
        .await
        .unwrap();
    assert_eq!(output.content, "1: ok\n");
    assert_eq!(h.permissions.requests().len(), 2);
}

#[tokio::test]
async fn directory_guidance_follows_lexical_parents_and_deduplicates_physical_versions() {
    use opencode_tools::read::instructions;
    use std::collections::HashSet;
    #[cfg(unix)]
    use std::os::unix::fs::symlink as link_dir;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_dir as link_dir;

    let h = Harness::new(AgentMode::Explore);
    h.write_fixture("AGENTS.md", "ROOT_ONLY");
    h.write_fixture("apps/AGENTS.md", "APP_RULES");
    h.write_fixture("apps/mobile/AGENTS.md", "MOBILE_RULES");
    h.write_fixture("vendor/AGENTS.md", "VENDOR_ONLY");
    h.write_fixture("vendor/lib/AGENTS.md", "LIB_RULES");
    h.write_fixture("vendor/lib/CLAUDE.md", "NO_FALLBACK");
    h.write_fixture("vendor/lib/sub/CLAUDE.md", "SUB_RULES");
    h.write_fixture("vendor/lib/sub/source", "example");
    link_dir(h.resolve("vendor/lib"), h.resolve("apps/mobile/deps")).unwrap();
    link_dir(h.resolve("vendor/lib"), h.resolve("other")).unwrap();
    link_dir(h.root(), h.resolve("apps/mobile/root")).unwrap();

    let mut seen = HashSet::new();
    for (path, expected) in [
        (
            "apps/mobile/deps/sub/source",
            vec!["APP_RULES", "MOBILE_RULES", "LIB_RULES", "SUB_RULES"],
        ),
        ("other/sub/source", vec![]),
        ("vendor/lib/sub/source", vec!["VENDOR_ONLY"]),
    ] {
        let mut out = ReadTool::for_agent()
            .execute(json!({"path":path}), &h.ctx)
            .await
            .unwrap();
        instructions::attach(&h.ctx, &mut out, |tag| seen.insert(tag.to_owned()))
            .await
            .unwrap();
        let lines = out
            .content
            .lines()
            .filter(|line| line.ends_with("_RULES") || line.ends_with("_ONLY"))
            .collect::<Vec<_>>();
        assert_eq!(lines, expected);
        assert!(!out.content.contains("NO_FALLBACK"));
        assert!(out.content.ends_with("1: example\n"));
        if path.starts_with("apps/") {
            assert!(out
                .content
                .contains("Instructions from apps/mobile/deps/sub/CLAUDE.md"));
        }
    }

    for (path, expected) in [
        (
            "apps/mobile/deps",
            vec!["APP_RULES", "MOBILE_RULES", "LIB_RULES"],
        ),
        (
            "apps/mobile/deps/AGENTS.md",
            vec!["APP_RULES", "MOBILE_RULES"],
        ),
        ("apps/mobile/root", vec![]),
    ] {
        let mut out = ReadTool::for_agent()
            .execute(json!({"path":path}), &h.ctx)
            .await
            .unwrap();
        instructions::attach(&h.ctx, &mut out, |_| true)
            .await
            .unwrap();
        let rules = out
            .content
            .lines()
            .filter(|line| line.ends_with("_RULES") && !line.starts_with("1: "))
            .collect::<Vec<_>>();
        assert_eq!(rules, expected);
        assert!(
            !out.content.contains("ROOT_ONLY")
                && !out.content.contains("VENDOR_ONLY")
                && !out.content.contains("NO_FALLBACK")
        );
    }
    h.write_fixture("vendor/lib/AGENTS.md", "CHANGED_LIB_RULES");
    let mut out = ReadTool::for_agent()
        .execute(json!({"path":"other/sub/source"}), &h.ctx)
        .await
        .unwrap();
    instructions::attach(&h.ctx, &mut out, |tag| seen.insert(tag.to_owned()))
        .await
        .unwrap();
    assert!(out.content.contains("CHANGED_LIB_RULES") && !out.content.contains("SUB_RULES"));
}

#[cfg(unix)]
#[tokio::test]
async fn directory_guidance_excludes_file_link_target_parents_and_unsafe_leaves() {
    use opencode_tools::read::instructions;
    use std::os::unix::fs::symlink;

    let mut h = Harness::new(AgentMode::Plan);
    h.write_fixture("apps/AGENTS.md", "ACTIVE_RULES");
    h.write_fixture("apps/package/AGENTS.md", "PACKAGE_RULES");
    h.write_fixture("vendor/AGENTS.md", "WRONG_TREE");
    h.write_fixture("vendor/lib/source", "example");
    h.write_fixture("apps/package/src/CLAUDE.md", "NO_FALLBACK");
    symlink(
        h.resolve("vendor/lib/source"),
        h.resolve("apps/package/src/file"),
    )
    .unwrap();
    symlink(
        h.resolve("vendor/AGENTS.md"),
        h.resolve("apps/package/src/AGENTS.md"),
    )
    .unwrap();
    symlink(h.resolve("apps"), h.resolve("alias")).unwrap();
    h.ctx.working_dir = h.root().join("apps");
    for path in ["package/src/file", "../alias/package/src/file"] {
        let mut out = ReadTool::for_agent()
            .execute(json!({"path":path}), &h.ctx)
            .await
            .unwrap();
        instructions::attach(&h.ctx, &mut out, |_| true)
            .await
            .unwrap();
        assert!(out.content.contains("PACKAGE_RULES"));
        assert!(
            !out.content.contains("ACTIVE_RULES")
                && !out.content.contains("WRONG_TREE")
                && !out.content.contains("NO_FALLBACK")
        );
        assert!(out.content.ends_with("1: example\n"));
    }
}

fn rewrite_guidance(path: &Path, text: &str, replace: bool) {
    let original = path.metadata().unwrap();
    assert_eq!(original.len(), text.len() as u64);
    let target = if replace {
        path.with_extension("pending")
    } else {
        path.to_path_buf()
    };
    std::fs::write(&target, text).unwrap();
    let file = std::fs::File::options().write(true).open(&target).unwrap();
    file.set_modified(original.modified().unwrap()).unwrap();
    drop(file);
    if replace {
        std::fs::rename(target, path).unwrap();
    }
    let updated = path.metadata().unwrap();
    assert_eq!(original.len(), updated.len());
    assert_eq!(original.modified().unwrap(), updated.modified().unwrap());
}

#[tokio::test]
async fn directory_guidance_rechecks_preserved_dates_before_reusing_a_claim() {
    use opencode_tools::read::instructions;
    use std::collections::HashSet;

    let h = Harness::new(AgentMode::Explore);
    h.write_fixture("pkg/source", "body");
    h.write_fixture("pkg/CLAUDE.md", "NO_FALLBACK");
    let rules = h.write_fixture("pkg/AGENTS.md", "ORIGINAL");
    let mut versions = HashSet::new();
    for (step, expected) in [
        ("first", Some("ORIGINAL")),
        ("unchanged", None),
        ("atomic", Some("REPLACED")),
        ("unchanged", None),
        ("in place", Some("MODIFIED")),
        ("unchanged", None),
        ("denied", None),
    ] {
        match step {
            "atomic" => rewrite_guidance(&rules, "REPLACED", true),
            "in place" => {
                // Leave a clock tick between two writes to this same file.
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                rewrite_guidance(&rules, "MODIFIED", false);
            }
            "denied" => {
                h.permissions.deny_target_containing("pkg/AGENTS.md");
                rewrite_guidance(&rules, "REJECTED", true);
            }
            _ => {}
        }
        let mut out = ReadTool::for_agent()
            .execute(json!({"path":"pkg/source"}), &h.ctx)
            .await
            .unwrap();
        let before = h.permissions.requests().len();
        instructions::attach(&h.ctx, &mut out, |tag| {
            assert_eq!(tag.len(), 24);
            assert!(tag.bytes().all(|b| b.is_ascii_hexdigit()));
            versions.insert(tag.to_owned())
        })
        .await
        .unwrap();
        if let Some(text) = expected {
            assert!(out.content.starts_with(instructions::HEADER));
            assert!(out.content.contains(text), "{step}: {}", out.content);
        } else {
            assert_eq!(out.content, "1: body\n", "{step}");
        }
        assert_eq!(
            h.permissions.requests().len() - before,
            usize::from(step != "unchanged")
        );
        assert!(out.content.ends_with("1: body\n"));
        assert!(!out.content.contains("NO_FALLBACK"));
    }
    assert_eq!(versions.len(), 4);
}

#[tokio::test]
async fn directory_guidance_rejects_an_in_place_edit_while_waiting_for_approval() {
    struct Revise(PathBuf);
    #[async_trait]
    impl PermissionRequester for Revise {
        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            assert!(request.target.ends_with("/pkg/AGENTS.md"));
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            rewrite_guidance(&self.0, "MODIFIED", false);
            Ok(PermissionDecision::Allow)
        }
    }
    let mut h = Harness::new(AgentMode::Explore);
    let path = h.write_fixture("pkg/AGENTS.md", "ORIGINAL");
    h.write_fixture("pkg/CLAUDE.md", "NO_FALLBACK");
    h.write_fixture("pkg/source", "body");
    let mut out = ReadTool::for_agent()
        .execute(json!({"path":"pkg/source"}), &h.ctx)
        .await
        .unwrap();
    h.ctx.permission_requester = Arc::new(Revise(path.clone()));
    opencode_tools::read::instructions::attach(&h.ctx, &mut out, |_| true)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "MODIFIED");
    assert_eq!(out.content, "1: body\n");
}

#[tokio::test]
async fn directory_guidance_drops_replaced_files_after_approval_even_with_identical_metadata() {
    use opencode_tools::read::instructions;
    struct Replace(PathBuf);
    #[async_trait]
    impl PermissionRequester for Replace {
        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            assert!(request.target.ends_with("/pkg/AGENTS.md"));
            let time = self.0.metadata().unwrap().modified().unwrap();
            std::fs::rename(&self.0, self.0.with_extension("old")).unwrap();
            std::fs::write(&self.0, "REPLACED").unwrap();
            std::fs::OpenOptions::new()
                .write(true)
                .open(&self.0)
                .unwrap()
                .set_modified(time)
                .unwrap();
            Ok(PermissionDecision::Allow)
        }
    }
    let mut h = Harness::new(AgentMode::Explore);
    let path = h.write_fixture("pkg/AGENTS.md", "ORIGINAL");
    h.write_fixture("pkg/CLAUDE.md", "NO_FALLBACK");
    h.write_fixture("pkg/source", "result");
    let mut out = ReadTool::for_agent()
        .execute(json!({"path":"pkg/source"}), &h.ctx)
        .await
        .unwrap();
    h.ctx.permission_requester = Arc::new(Replace(path.clone()));
    instructions::attach(&h.ctx, &mut out, |_| true)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "REPLACED");
    assert_eq!(out.content, "1: result\n");
}

#[cfg(unix)]
#[tokio::test]
async fn directory_guidance_discards_the_chain_when_an_alias_changes_during_review() {
    use opencode_tools::read::instructions;
    use std::os::unix::fs::symlink;
    struct Redirect {
        alias: PathBuf,
        destination: PathBuf,
    }
    #[async_trait]
    impl PermissionRequester for Redirect {
        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            if request.target.ends_with("/app/deps/AGENTS.md") {
                std::fs::remove_file(&self.alias).unwrap();
                symlink(&self.destination, &self.alias).unwrap();
            } else {
                assert!(request.target.ends_with("/app/AGENTS.md"));
            }
            Ok(PermissionDecision::Allow)
        }
    }

    let mut h = Harness::new(AgentMode::Plan);
    h.write_fixture("app/AGENTS.md", "STALE_PARENT");
    h.write_fixture("lib/AGENTS.md", "STALE_CHILD");
    h.write_fixture("lib/file", "original");
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("AGENTS.md"), "EXTERNAL").unwrap();
    std::fs::write(outside.path().join("file"), "unexpected").unwrap();
    let alias = h.resolve("app/deps");
    symlink(h.resolve("lib"), &alias).unwrap();
    let mut out = ReadTool::for_agent()
        .execute(json!({"path":"app/deps/file"}), &h.ctx)
        .await
        .unwrap();
    h.ctx.permission_requester = Arc::new(Redirect {
        alias: alias.clone(),
        destination: outside.path().to_owned(),
    });
    instructions::attach(&h.ctx, &mut out, |_| true)
        .await
        .unwrap();
    assert_eq!(
        alias.canonicalize().unwrap(),
        outside.path().canonicalize().unwrap()
    );
    assert_eq!(out.content, "1: original\n");
}

#[tokio::test]
async fn context_patch_uses_the_matched_line_endings_and_preserves_context_bytes() {
    for (before, chunk, after) in [
        (
            "header\nanchor\r\nold\r\nlast",
            " anchor\n-old\n+new\n last",
            "header\nanchor\r\nnew\r\nlast",
        ),
        (
            "header\r\nanchor\nold\nlast",
            " anchor\n-old\n+new\n last",
            "header\r\nanchor\nnew\nlast",
        ),
        (
            "header\nanchor\r\nlast",
            " anchor\n+new\n last",
            "header\nanchor\r\nnew\r\nlast",
        ),
        (
            "header\nanchor\r\nlast",
            "+appended",
            "header\nanchor\r\nlast\r\nappended",
        ),
        (
            "header\nanchor\r\nlast\r\n",
            "+appended",
            "header\nanchor\r\nlast\r\nappended\r\n",
        ),
        (
            "head\r\nfirst\r\nuntouched\nnext\r\ntail",
            "-first\n-untouched\n-next\n+changed\n+untouched\n+other",
            "head\r\nchanged\r\nuntouched\nother\r\ntail",
        ),
        (
            "head\r\n  anchor \nold\r\nlast\n",
            " anchor\n-old\n+new\n last",
            "head\r\n  anchor \nnew\r\nlast\n",
        ),
        (
            "\u{feff}title\nα\r\nold\r\nmiddle\nold\nlast",
            " α\n-old\n+first\n@@ middle\n-old\n+second",
            "\u{feff}title\nα\r\nfirst\r\nmiddle\nsecond\nlast",
        ),
        (
            "top\none\r\ntwo\nlast",
            "-one\n-two\n+added\n+one\n+two",
            "top\nadded\none\r\ntwo\nlast",
        ),
        (
            "first\r\nold",
            "-old\n+first line\n+last line\n*** End of File",
            "first\r\nfirst line\r\nlast line",
        ),
        ("old", "-old\n+new", "new"),
        ("head\r\nlast", "-last", "head"),
        ("single\n", "-single\n+updated\n+", "updated\n\n"),
    ] {
        let h = Harness::new(AgentMode::Build);
        let path = h.write_fixture("example", before);
        let patch =
            format!("*** Begin Patch\n*** Update File: example\n@@\n{chunk}\n*** End Patch");
        let output = ApplyPatchTool::new()
            .execute(json!({"patchText":patch}), &h.ctx)
            .await
            .unwrap();
        assert_eq!(
            h.read_fixture("example"),
            after,
            "{before:?} with {chunk:?}"
        );
        assert_eq!(
            h.tracker.get(&path).unwrap().hash,
            hash_of(after.as_bytes())
        );
        assert_eq!(
            h.snapshots.calls()[0].observed,
            vec![Some(before.as_bytes().to_vec())]
        );
        assert!(output.diff.unwrap().contains("--- a/example"));
    }
}

#[tokio::test]
async fn context_patch_unicode_uses_the_strongest_unambiguous_tier_and_original_bytes() {
    for (before, chunk, after) in [
        (
            "\u{feff}Cafe\u{301} − 1\r\n\t“Here”\u{202f}  \n‘old’—value\r\nX\u{3000}Y",
            "@@ Café - 1\n \"Here\"\n-'old'-value\n+‘new’\n X Y",
            "\u{feff}Cafe\u{301} − 1\r\n\t“Here”\u{202f}  \n‘new’\r\nX\u{3000}Y",
        ),
        ("café\nx\n", "-cafe\u{301}\n+new", "new\nx\n"),
        ("one\u{00a0}two", "-one two\n+one", "one"),
        ("‘a’\n'a' \n'a'\n", "-'a'\n+new", "‘a’\n'a' \nnew\n"),
        ("‘a’\n  'a'\n'a' \n", "-'a'\n+new", "‘a’\n  'a'\nnew\n"),
        ("‘a’\n  'a'\n", "-'a'\n+new", "‘a’\nnew\n"),
        ("’\n’\n’\nx\n", " '\n '\n-x\n+z", "’\n’\n’\nz\n"),
        ("é\né", "-e\u{301}\n+z\n*** End of File", "é\nz"),
    ] {
        let h = Harness::new(AgentMode::Build);
        let path = h.write_fixture("example", before);
        let patch =
            format!("*** Begin Patch\n*** Update File: example\n@@\n{chunk}\n*** End Patch");
        ApplyPatchTool::new()
            .execute(json!({"patchText":patch}), &h.ctx)
            .await
            .unwrap();
        assert_eq!(h.read_fixture("example"), after, "{chunk:?}");
        assert_eq!(
            h.tracker.get(&path).unwrap().hash,
            hash_of(after.as_bytes())
        );
        assert_eq!(
            h.snapshots.calls()[0].observed,
            vec![Some(before.as_bytes().to_vec())]
        );
    }
}

#[tokio::test]
async fn context_patch_unicode_never_guesses_or_changes_unified_hunk_matching() {
    for (before, chunk, message) in [
        ("’\n‘\n’\n", "-'\n-'\n+z", "ambiguous context"),
        ("‘a’\n'a' \n'a'  \n", "-'a'\n+z", "ambiguous context"),
        (
            "‘Café’\n‘Cafe\u{301}’\nx",
            "@@ 'Café'\n-x\n+y",
            "ambiguous context",
        ),
        ("value － 1\n", "-value - 1\n+z", "context not found"),
        ("é\n", "-e\n+z", "context not found"),
        ("’\n", "@@ -1 +1 @@\n-'\n+z", "does not match"),
    ] {
        let h = Harness::new(AgentMode::Build);
        let path = h.write_fixture("example", before);
        let patch = if chunk.starts_with("@@ -") {
            format!("--- a/example\n+++ b/example\n{chunk}\n")
        } else {
            format!("*** Begin Patch\n*** Update File: example\n@@\n{chunk}\n*** End Patch")
        };
        let error = ApplyPatchTool::new()
            .execute(json!({"patchText":patch}), &h.ctx)
            .await
            .unwrap_err();
        assert!(expect_invalid_input(error).contains(message), "{chunk:?}");
        assert_eq!(h.read_fixture("example"), before);
        assert!(h.snapshots.calls().is_empty());
        assert!(h.tracker.get(&path).is_none());
    }
}

#[tokio::test]
async fn an_anchor_above_two_identical_mixed_ending_rows_does_not_pick_one() {
    let h = Harness::new(AgentMode::Build);
    let before = "\u{feff}title\nα\r\nold\r\nmiddle\nold\nlast";
    let path = h.write_fixture("example", before);
    // An @@ anchor narrows the search to the rest of the file. The
    // later independent @@ anchor cannot resolve the first ambiguity.
    let patch="*** Begin Patch\n*** Update File: example\n@@\n@@ α\n-old\n+first\n@@ middle\n-old\n+second\n*** End Patch";
    let error = ApplyPatchTool::new()
        .execute(json!({"patchText":patch}), &h.ctx)
        .await
        .unwrap_err();
    assert!(expect_invalid_input(error).contains("ambiguous context"));
    assert_eq!(h.read_fixture("example"), before);
    assert!(h.snapshots.calls().is_empty());
    assert!(h.tracker.get(&path).is_none());
}

#[tokio::test]
async fn mixed_ending_move_keeps_untouched_lines_and_unified_changes_use_explicit_bytes() {
    let h = Harness::new(AgentMode::Build);
    let before = "\u{feff}start\nold\r\nlast";
    h.write_fixture("source", before);
    let patch = ApplyPatchTool::new();
    let moved=patch.execute(json!({"patch":"*** Begin Patch\n*** Update File: source\n*** Move to: nested/moved\n@@\n-old\n+edited\n*** End Patch"}),&h.ctx).await.unwrap();
    assert_eq!(
        h.read_fixture("nested/moved"),
        "\u{feff}start\nedited\r\nlast"
    );
    assert!(!h.exists("source"));
    assert!(moved.diff.unwrap().contains("+edited\r\n"));
    patch.execute(json!({"patch":"--- a/nested/moved\n+++ b/nested/moved\n@@ -2 +2 @@\n-edited\r\n+edited\n"}), &h.ctx).await.unwrap();
    assert_eq!(
        h.read_fixture("nested/moved"),
        "\u{feff}start\nedited\nlast"
    );
    let invalid=patch.execute(json!({"patch":"--- a/nested/moved\n+++ b/nested/moved\n@@ -2 +2 @@\n-edited\r\n+bad\r\n"}), &h.ctx).await.unwrap_err();
    assert!(expect_invalid_input(invalid).contains("does not match"));
    assert_eq!(h.snapshots.calls().len(), 2);
    assert_eq!(
        h.read_fixture("nested/moved"),
        "\u{feff}start\nedited\nlast"
    );
}

#[tokio::test]
async fn context_patch_edits_moves_adds_and_deletes_in_one_snapshot() {
    let h = Harness::new(AgentMode::Build);
    let source = h.write_fixture("old file", "\u{feff}start\r\n  keep  \r\nold\r\nend\r\nold");
    let dest = h.resolve("pkg/new file");
    let gone = h.write_fixture("remove", "gone");
    let added = h.resolve("a/code");
    let args = json!({"patchText":r#"*** Begin Patch
*** Update File: old file
*** Move to: pkg/new file
@@ start
 keep
-old
+updated
@@
-old
+final
*** End of File
*** Add File: a/code
+message
+
*** Delete File: remove
*** End Patch"#});
    let patch = ApplyPatchTool::new();
    let locked = patch.affected_paths(&args);
    assert_eq!(locked.len(), 4);
    assert!(locked[0].ends_with("old file") && locked[1].ends_with("pkg/new file"));
    let output = patch.execute(args, &h.ctx).await.unwrap();
    let expected = "\u{feff}start\r\n  keep  \r\nupdated\r\nend\r\nfinal";
    assert_eq!(h.read_fixture("pkg/new file"), expected);
    assert!(!source.exists() && !gone.exists());
    assert_eq!(h.read_fixture("a/code"), "message\n\n");
    let paths = vec![source.clone(), dest.clone(), added, gone];
    assert_eq!(
        h.permissions.requests(),
        paths
            .iter()
            .map(|p| (PermissionAction::Edit, normalize_path(p)))
            .collect::<Vec<_>>()
    );
    assert_eq!(h.snapshots.calls().len(), 1);
    assert_eq!(h.snapshots.calls()[0].paths, paths);
    assert_eq!(
        h.tracker.get(&dest).unwrap().hash,
        hash_of(expected.as_bytes())
    );
    assert!(h.tracker.get(&source).is_none());
    assert!(output.diff.unwrap().contains("+updated"));
}

#[tokio::test]
async fn context_patch_self_update_is_one_reviewed_edit_beside_a_real_move_chain() {
    for (from, to) in [
        ("src/same.txt", "./src/same.txt"),
        ("./src/same.txt", "src/same.txt"),
        ("src/same.txt", "src/same.txt"),
    ] {
        let h = Harness::new(AgentMode::Build);
        let same = h.write_fixture("src/same.txt", "before\n");
        let old = h.write_fixture("old.txt", "a\nb\nc\n");
        let new = h.resolve("moved.txt");
        let patch = format!(
            "*** Begin Patch
*** Update File: {from}
*** Move to: {to}
@@
-before
+after
*** Update File: old.txt
@@
-a
+A
*** Update File: old.txt
*** Move to: moved.txt
@@
-b
+B
*** Update File: moved.txt
@@
-c
+C
*** End Patch"
        );
        let args = json!({"patch":patch});
        let tool = ApplyPatchTool::new();
        let locks = tool.affected_paths(&args);
        assert_eq!(locks.len(), 3);
        assert!(locks[0].ends_with("src/same.txt"));
        let result = tool.execute(args, &h.ctx).await.unwrap();
        let paths = vec![same.clone(), old.clone(), new];
        assert_eq!(h.snapshots.calls().len(), 1);
        assert_eq!(h.snapshots.calls()[0].paths, paths);
        assert_eq!(
            h.permissions.requests(),
            paths
                .iter()
                .map(|p| (PermissionAction::Edit, normalize_path(p)))
                .collect::<Vec<_>>()
        );
        assert_eq!(h.read_fixture("src/same.txt"), "after\n");
        assert!(!old.exists());
        assert_eq!(h.read_fixture("moved.txt"), "A\nB\nC\n");
        assert_eq!(h.tracker.get(&same).unwrap().hash, hash_of(b"after\n"));
        assert_eq!(result.metadata["modified"], json!([normalize_path(&same)]));
        let diff = result.diff.unwrap();
        assert_eq!(diff.matches("+after").count(), 1);
        let previews = h.permissions.previews.lock().unwrap();
        let preview = previews[0].as_deref().unwrap();
        assert!(preview.contains(&format!("Update {from}")));
        assert_eq!(preview.matches("- before\n+ after").count(), 1);
        assert!(!preview.contains("Move to"));
    }
}

#[tokio::test]
async fn context_patch_self_update_rejects_empty_unchanged_conflicting_and_aliased_moves() {
    let h = Harness::new(AgentMode::Build);
    let file = h.write_fixture("file", "before\n");
    h.write_fixture("File", "before\n");
    let tool = ApplyPatchTool::new();
    for change in [
        "*** Move to: ./file",
        "*** Move to: File\n@@\n-before\n+after",
        "*** Move to: file\n@@\n-before\n+before",
        "*** Move to: folder/../file\n@@\n-before\n+after",
        "*** Move to: ././file\n@@\n-before\n+after",
        "*** Move to: ./file\n@@\n-before\n+after\n*** Update File: file\n@@\n-after\n+other",
    ] {
        let patch = format!("*** Begin Patch\n*** Add File: extra\n+added\n*** Update File: file\n{change}\n*** End Patch");
        assert!(tool.execute(json!({"patch":patch}), &h.ctx).await.is_err());
    }
    let change = json!({"patch":"*** Begin Patch\n*** Update File: file\n*** Move to: ./file\n@@\n-before\n+after\n*** End Patch"});
    h.tracker.record(&file, "stale");
    assert!(matches!(
        tool.execute(change.clone(), &h.ctx).await,
        Err(ToolError::StaleFile(_))
    ));
    h.permissions.deny_target_containing("file");
    assert!(matches!(
        tool.execute(change, &h.ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    assert!(h.snapshots.calls().is_empty());
    assert_eq!(h.read_fixture("file"), "before\n");
    assert_eq!(h.read_fixture("File"), "before\n");
    assert!(!h.exists("extra"));
}

#[cfg(unix)]
#[tokio::test]
async fn context_patch_self_update_never_follows_a_link_alias() {
    use std::os::unix::fs::symlink;
    let h = Harness::new(AgentMode::Build);
    let file = h.write_fixture("real/path", "before\n");
    symlink(&file, h.resolve("link")).unwrap();
    symlink(h.resolve("real"), h.resolve("alias")).unwrap();
    std::fs::hard_link(h.write_fixture("original", "before\n"), h.resolve("hard")).unwrap();
    for name in ["link", "alias/path", "hard"] {
        let patch = format!("*** Begin Patch\n*** Update File: {name}\n*** Move to: ./{name}\n@@\n-before\n+after\n*** End Patch");
        assert!(ApplyPatchTool::new()
            .execute(json!({"patch":patch}), &h.ctx)
            .await
            .is_err());
    }
    assert!(h.snapshots.calls().is_empty());
    assert_eq!(h.read_fixture("real/path"), "before\n");
    assert_eq!(h.read_fixture("hard"), "before\n");
}

#[tokio::test]
async fn context_patch_self_update_rolls_back_when_a_later_write_fails() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("same", "before\n");
    h.write_fixture("blocked", "file");
    let patch = "*** Begin Patch\n*** Update File: same\n*** Move to: ./same\n@@\n-before\n+after\n*** Add File: blocked/new\n+bad\n*** End Patch";
    assert!(matches!(
        ApplyPatchTool::new()
            .execute(json!({"patch":patch}), &h.ctx)
            .await,
        Err(ToolError::Io(_))
    ));
    assert_eq!(h.read_fixture("same"), "before\n");
    assert_eq!(h.read_fixture("blocked"), "file");
    assert_eq!(h.snapshots.calls().len(), 1);
}

#[tokio::test]
async fn context_patch_rejects_ambiguous_stale_and_partial_changes_before_snapshot() {
    let h = Harness::new(AgentMode::Build);
    let file = h.write_fixture("file", "value\nmiddle\nvalue\n");
    h.write_fixture("existing", "keep");
    let patch = ApplyPatchTool::new();
    for op in [
        "@@\n-value\n+new",
        "@@\n-missing\n+new",
        "*** Move to: existing",
        "@@\n-middle\n+new\n*** End of File",
    ] {
        let text = format!("*** Begin Patch\n*** Add File: extra\n+added\n*** Update File: file\n{op}\n*** End Patch");
        let err = patch
            .execute(json!({"patch":text}), &h.ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, ToolError::InvalidInput(_)), "{err:?}");
    }
    h.tracker.record(&file, "stale");
    let err = patch
        .execute(
            json!({"patch":"*** Begin Patch\n*** Delete File: file\n*** End Patch"}),
            &h.ctx,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::StaleFile(_)));
    assert!(h.snapshots.calls().is_empty());
    assert_eq!(h.read_fixture("file"), "value\nmiddle\nvalue\n");
    assert_eq!(h.read_fixture("existing"), "keep");
    assert!(!h.exists("extra"));
}

#[tokio::test]
async fn context_patch_refuses_bad_syntax_and_unapproved_moves_before_writing() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("file", "body\n");
    let patch = ApplyPatchTool::new();
    for op in [
        "*** Add File: missing\nnot prefixed",
        "*** Update File: file\n@@",
        "*** Delete File: file\n-value",
        "*** Move to: new",
        "*** Delete File: file\n*** End Patch\nextra",
    ] {
        let text = format!("*** Begin Patch\n{op}\n*** End Patch");
        let err = patch
            .execute(json!({"patch":text}), &h.ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, ToolError::InvalidArguments(_)), "{err:?}");
    }
    let mv = |name: &str| json!({"patch":format!("*** Begin Patch\n*** Update File: file\n*** Move to: {name}\n*** End Patch")});
    assert!(patch.execute(mv("../escape"), &h.ctx).await.is_err());
    assert!(h.permissions.requests().is_empty());
    h.permissions.deny_target_containing("denied");
    assert!(matches!(
        patch.execute(mv("denied"), &h.ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    assert_eq!(h.permissions.requests().len(), 2);
    assert!(h.snapshots.calls().is_empty());
    assert_eq!(h.read_fixture("file"), "body\n");
    assert!(!h.exists("denied"));
}

#[tokio::test]
async fn context_patch_rolls_back_a_move_if_a_later_write_fails() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("src", "original");
    h.write_fixture("blocked", "file");
    let patch = "*** Begin Patch\n*** Update File: src\n*** Move to: dest\n*** Add File: blocked/new\n+bad\n*** End Patch";
    let err = ApplyPatchTool::new()
        .execute(json!({"patch":patch}), &h.ctx)
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::Io(_)));
    assert_eq!(h.read_fixture("src"), "original");
    assert!(!h.exists("dest"));
    assert_eq!(h.snapshots.calls().len(), 1);
}

#[tokio::test]
async fn read_pdf_selects_absolute_pages_after_the_default_cap_and_clamps_to_eof() {
    let h = Harness::new(AgentMode::Plan);
    let mut fixture = PdfFixture::new().compressed().no_media_box_page(&["bad"]);
    for i in 2..=207 {
        fixture = fixture.owned_text_page(vec![format!("line {i}.")]);
    }
    let path = h.write_fixture("book.bin", fixture.build());
    let tool = ReadTool::for_agent();
    let schema = tool.definition().parameters;
    assert_eq!(schema["properties"]["pages"]["type"], "string");
    assert_eq!(schema["properties"]["page_char"]["minimum"], 1);
    for (range, first, last) in [
        ("201", 201, 201),
        ("202-204", 202, 204),
        ("205-", 205, 207),
        ("206-999", 206, 207),
    ] {
        let page = tool
            .execute(json!({"path":"book.bin","pages":range}), &h.ctx)
            .await
            .unwrap();
        assert_eq!(page.metadata["first_page"], first);
        assert_eq!(page.metadata["last_page"], last);
        assert_eq!(page.metadata["pages"], 207);
        assert_eq!(page.metadata["pages_extracted"], last - first + 1);
        assert_eq!(page.metadata["pages_failed"], json!([]));
        assert!(page.metadata["next_pages"].is_null());
        assert!(!page.truncated);
        assert!(page
            .content
            .starts_with(&format!("--- Page {first} ---\nline {first}.")));
        assert!(page.content.contains(&format!("line {last}.")));
        assert!(!page.content.contains(&format!("line {}.", first - 1)));
        assert!(!page.content.contains(&format!("line {}.", last + 1)));
    }
    let direct = ReadTool::new()
        .execute(json!({"path":"book.bin","pages":"3-"}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(direct.metadata["next_pages"], "203-207");
    assert_eq!(direct.metadata["pages_extracted"], 200);
    assert!(direct.content.contains("Continue with pages=\"203-207\""));
    assert!(direct.truncated);
    assert!(h.tracker.get(&path).is_none());
    assert_eq!(h.permissions.requests().len(), 5);
}

#[tokio::test]
async fn read_pdf_agent_continuations_reconstruct_unicode_within_line_and_byte_limits() {
    let h = Harness::new(AgentMode::Explore);
    let lines: Vec<_> = (1..=250).map(|i| format!("Row_{i}: café")).collect();
    let large_line = "été ".repeat(9500) + "end";
    let fixture = PdfFixture::new()
        .compressed()
        .text_page(&["omit"])
        .owned_text_page(lines)
        .text_page(&[&large_line])
        .text_page(&["after"]);
    h.write_fixture("mixed.pdf", fixture.build());
    let tool = ReadTool::for_agent();
    for page in ["2", "3"] {
        let reference = ReadTool::new()
            .execute(json!({"path":"mixed.pdf","pages":page}), &h.ctx)
            .await
            .unwrap();
        let body = |text: &str| {
            text.split_once('\n')
                .unwrap()
                .1
                .split_once("\n\n[PDF pages")
                .unwrap()
                .0
                .to_owned()
        };
        let expected = body(&reference.content);
        let mut got = String::new();
        let mut position = 1;
        loop {
            let result = tool
                .execute(
                    json!({"path":"mixed.pdf","pages":page,"page_char":position}),
                    &h.ctx,
                )
                .await
                .unwrap();
            assert!(result.content.len() <= opencode_core::agent::MAX_TOOL_OUTPUT_BYTES);
            assert!(result.content.lines().count() <= opencode_core::agent::MAX_TOOL_OUTPUT_LINES);
            got.push_str(&body(&result.content));
            if !result.truncated {
                break;
            }
            assert_eq!(result.metadata["next_pages"], page);
            let next = result.metadata["next_page_char"].as_u64().unwrap() as usize;
            assert!(next > position && next <= expected.chars().count());
            assert_eq!(next, got.chars().count() + 1);
            assert!(result.content.contains(&format!("page_char={next}")));
            position = next;
        }
        assert!(position > 1, "expected at least two chunks for page {page}");
        assert_eq!(got, expected);
    }
}

#[tokio::test]
async fn read_pdf_agent_paging_prefers_complete_pages_and_stops_at_the_requested_end() {
    let h = Harness::new(AgentMode::Build);
    let mut fixture = PdfFixture::new();
    for i in 1..=150 {
        fixture = fixture.owned_text_page(vec![format!("ROW_{i}")]);
    }
    h.write_fixture("pg.pdf", fixture.build());
    let mut pages = "2-141".to_owned();
    let mut seen = Vec::new();
    loop {
        let result = ReadTool::for_agent()
            .execute(json!({"path":"pg.pdf","pages":pages}), &h.ctx)
            .await
            .unwrap();
        assert!(result.content.lines().count() <= 200);
        seen.extend(result.content.lines().filter_map(|line| {
            line.strip_prefix("ROW_")
                .map(|n| n.parse::<usize>().unwrap())
        }));
        if !result.truncated {
            break;
        }
        assert!(seen.len() < 140);
        assert_eq!(result.metadata["next_page_char"], 1);
        pages = result.metadata["next_pages"].as_str().unwrap().to_owned();
        assert_eq!(pages, format!("{}-141", seen.len() + 2));
        assert!(result.content.contains(&format!("pages=\"{pages}\"")));
    }
    assert_eq!(seen, (2..=141).collect::<Vec<_>>());
}

#[tokio::test]
async fn read_pdf_ranges_validate_arguments_permission_bounds_and_cancellation() {
    let h = Harness::new(AgentMode::Explore);
    let tool = ReadTool::for_agent();
    h.write_fixture(
        "book.pdf",
        PdfFixture::new()
            .text_page(&["abc"])
            .raw_page(b"0 0 1 RG 72 72 200 100 re S")
            .build(),
    );
    for pages in [
        "",
        "0",
        "-1",
        "5-4",
        "2-0",
        "1,3",
        "2--",
        "3.4",
        "4294967296",
    ] {
        let error = tool
            .execute(json!({"path":"book.pdf","pages":pages}), &h.ctx)
            .await
            .unwrap_err();
        assert!(
            matches!(error, ToolError::InvalidInput(_)),
            "{pages}: {error}"
        );
    }
    for args in [
        json!({"path":"book.pdf","page_char":2}),
        json!({"path":"book.pdf","pages":"2","page_char":0}),
        json!({"path":"../outside.pdf","pages":"1"}),
    ] {
        assert!(matches!(
            tool.execute(args, &h.ctx).await,
            Err(ToolError::InvalidInput(_))
        ));
    }
    assert!(h.permissions.requests().is_empty());
    h.write_fixture("notes.txt", "abc");
    for args in [
        json!({"path":"book.pdf","pages":"1","page_char":4}),
        json!({"path":"book.pdf","pages":"2"}),
        json!({"path":"book.pdf","pages":"3-"}),
        json!({"path":"notes.txt","pages":"1"}),
        json!({"path":".","pages":"1"}),
    ] {
        assert!(
            matches!(
                tool.execute(args.clone(), &h.ctx).await,
                Err(ToolError::InvalidInput(_))
            ),
            "{args:?}"
        );
    }
    let mut cancel = h.ctx.clone();
    cancel.cancel = tokio_util::sync::CancellationToken::new();
    cancel.cancel.cancel();
    let args = json!({"path":"book.pdf","pages":"1"});
    assert!(matches!(
        tool.execute(args.clone(), &cancel).await,
        Err(ToolError::Cancelled)
    ));
    h.permissions.deny_target_containing("book.pdf");
    assert!(matches!(
        tool.execute(args, &h.ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
}

async fn missing_agent_read(h: &Harness, path: &str) -> String {
    let error = ReadTool::for_agent()
        .execute(json!({"path":path}), &h.ctx)
        .await
        .unwrap_err();
    match error {
        ToolError::NotFound(message) => message,
        other => panic!("expected missing file error, got {other:?}"),
    }
}

#[tokio::test]
async fn read_alternate_uses_the_actual_approved_file_for_text_tracking_and_image_delivery() {
    let mut h = Harness::new(AgentMode::Build);
    let contents = "alpha\nbeta\ngamma\n";
    h.write_fixture("src/Cafe\u{301}\u{a0}Ian’s.txt", contents);
    h.ctx.working_dir = h.root().join("src");
    let requested = h.resolve("Café Ian's.txt");
    let actual = std::fs::read_dir(&h.ctx.working_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let lsp = h.enable_lsp();
    let out = ReadTool::for_agent()
        .execute(
            json!({"path":"Café Ian's.txt","offset":2,"limit":1}),
            &h.ctx,
        )
        .await
        .unwrap();
    let name = normalize_path(&actual);
    assert_eq!(out.metadata["path"], name);
    assert!(out
        .content
        .contains(actual.file_name().unwrap().to_str().unwrap()));
    assert!(out.content.contains("2: beta\n"));
    assert!(!out.content.contains("alpha") && !out.content.contains("gamma"));
    assert_eq!(out.metadata["next_offset"], 3);
    assert_eq!(
        h.tracker.get(&actual).unwrap().hash,
        hash_of(contents.as_bytes())
    );
    assert!(h.tracker.get(&requested).is_none());
    assert_eq!(lsp.calls(), [actual]);
    assert_eq!(
        h.permissions.requests(),
        [
            (PermissionAction::Read, normalize_path(&requested)),
            (PermissionAction::Read, normalize_path(&h.ctx.working_dir)),
            (PermissionAction::Read, name),
        ]
    );
    assert!(!requested.exists());

    let photo = h.write_fixture(
        "src/Screenshot 6.32\u{202f}PM.png",
        image_fixture(PNG_2X2_RED_B64),
    );
    let image = ReadTool::for_agent()
        .execute(json!({"path":"Screenshot 6.32 PM.png"}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(image.metadata["path"], normalize_path(&photo));
    assert!(image.content.contains("Screenshot 6.32\u{202f}PM.png"));
    assert_eq!(image.images[0].data, PNG_2X2_RED_B64);
    assert_eq!(
        h.permissions.requests().last().unwrap().1,
        normalize_path(&photo)
    );
    assert!(h.tracker.get(&photo).is_none());
}

#[tokio::test]
async fn read_alternate_denials_and_protected_paths_never_disclose_a_match() {
    struct NoListing {
        expected: String,
        parent: String,
    }
    #[async_trait]
    impl PermissionRequester for NoListing {
        async fn request(
            &self,
            req: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            if req.target == self.expected {
                return Ok(PermissionDecision::Allow);
            }
            assert_eq!(req.target, self.parent, "the candidate must stay private");
            Ok(PermissionDecision::Deny)
        }
    }
    let mut blocked = Harness::new(AgentMode::Build);
    let path = blocked.write_fixture("notes/Ian’s.txt", "PRIVATE");
    let expected = normalize_path(&blocked.resolve("notes/Ian's.txt"));
    blocked.ctx.permission_requester = Arc::new(NoListing {
        expected: expected.clone(),
        parent: normalize_path(&blocked.resolve("notes")),
    });
    assert_eq!(
        missing_agent_read(&blocked, "notes/Ian's.txt").await,
        expected
    );
    assert!(blocked.tracker.get(&path).is_none());

    for requested in [
        "hidden/.Ian's.txt",
        ".local/Ian's.txt",
        "credentials/Ian's.txt",
        "Ian's.pem",
        "Ian's.env.txt",
    ] {
        let h = Harness::new(AgentMode::Plan);
        let actual = h.write_fixture(&requested.replace('\'', "‘"), "PRIVATE");
        let miss = missing_agent_read(&h, requested).await;
        assert_eq!(miss, normalize_path(&h.resolve(requested)));
        assert!(h
            .permissions
            .requests()
            .iter()
            .all(|(_, p)| *p != normalize_path(&actual)));
        assert!(h.tracker.get(&actual).is_none());
    }

    for rule in ["docs/Ian's.txt", "docs/Ian’s.txt", "docs/"] {
        let h = Harness::new(AgentMode::Explore);
        h.write_fixture(".gitignore", rule);
        let actual = h.write_fixture("docs/Ian’s.txt", "PRIVATE");
        let miss = missing_agent_read(&h, "docs/Ian's.txt").await;
        assert_eq!(miss, normalize_path(&h.resolve("docs/Ian's.txt")));
        assert!(h
            .permissions
            .requests()
            .iter()
            .all(|(_, p)| *p != normalize_path(&actual)));
        assert!(h.tracker.get(&actual).is_none());
    }

    let h = Harness::new(AgentMode::Build);
    let actual = h.write_fixture("docs/Copy\u{a0}1.txt", "PRIVATE");
    h.permissions.deny_target_containing("Copy\u{a0}1.txt");
    let requested = "docs/Copy 1.txt";
    let miss = missing_agent_read(&h, requested).await;
    assert_eq!(miss, normalize_path(&h.resolve(requested)));
    assert_eq!(
        h.permissions.requests().last().unwrap().1,
        normalize_path(&actual)
    );
    assert!(h.tracker.get(&actual).is_none());
    assert!(!h.exists(requested));
}

#[tokio::test]
async fn read_alternate_never_converts_an_exact_denial_document_page_or_direct_read() {
    let h = Harness::new(AgentMode::Build);
    let actual = h.write_fixture("Ian’s.log", "SECRET");
    let requested = "Ian's.log";
    assert!(matches!(
        ReadTool::new()
            .execute(json!({"path":requested}), &h.ctx)
            .await,
        Err(ToolError::NotFound(_))
    ));
    let tool = ReadTool::for_agent();
    for args in [
        json!({"path":requested, "native_pdf":true}),
        json!({"path":requested, "pages":"1"}),
        json!({"path":requested, "pages":"1", "page_char":2}),
    ] {
        assert!(matches!(
            tool.execute(args, &h.ctx).await,
            Err(ToolError::NotFound(_))
        ));
    }
    assert!(h.tracker.get(&actual).is_none());
    h.write_fixture("Ian’s.pdf", "SECRET");
    h.write_fixture("Ian’s.bin", "%PDF-1.4\nSECRET");
    for path in ["Ian's.pdf", "Ian's.bin"] {
        assert!(!missing_agent_read(&h, path).await.contains("SECRET"));
    }
    h.write_fixture(requested, "exact");
    let exact = tool
        .execute(json!({"path":requested}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(exact.content, "1: exact\n");
    h.permissions.deny_target_containing(requested);
    let n = h.permissions.requests().len();
    assert!(matches!(
        tool.execute(json!({"path":requested}), &h.ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    assert_eq!(h.permissions.requests().len(), n + 1);
    assert!(h.tracker.get(&actual).is_none());
}

#[tokio::test]
async fn read_alternate_requires_unique_case_sensitive_equivalence_and_a_complete_listing() {
    for different in [
        "Docs\u{a0}v1.txt",
        "docs\u{2009}v1.txt",
        "docs ｖ1.txt",
        "docs v1.md",
    ] {
        let h = Harness::new(AgentMode::Explore);
        let actual = h.write_fixture(different, "PRIVATE");
        let miss = missing_agent_read(&h, "docs v1.txt").await;
        assert!(!miss.contains("PRIVATE"));
        assert!(h.tracker.get(&actual).is_none());
    }
    for second in ["file", "ignored", "folder"] {
        let h = Harness::new(AgentMode::Explore);
        h.write_fixture("docs\u{a0}v1.txt", "one");
        let other = "docs\u{202f}v1.txt";
        if second == "folder" {
            std::fs::create_dir(h.resolve(other)).unwrap();
        } else {
            h.write_fixture(other, "two");
        }
        if second == "ignored" {
            h.write_fixture(".ignore", other);
        }
        let requested = "docs v1.txt";
        assert_eq!(
            missing_agent_read(&h, requested).await,
            normalize_path(&h.resolve(requested))
        );
        assert!(h
            .permissions
            .requests()
            .iter()
            .all(|(_, path)| !path.contains(['\u{a0}', '\u{202f}'])));
    }
    let h = Harness::new(AgentMode::Plan);
    let actual = h.write_fixture("docs\u{a0}v1.txt", "PRIVATE");
    for n in 0..512 {
        h.write_fixture(&format!("entry{n}"), "");
    }
    assert!(!missing_agent_read(&h, "docs v1.txt")
        .await
        .contains("PRIVATE"));
    assert!(h.tracker.get(&actual).is_none());
}

#[tokio::test]
async fn read_alternate_reserves_the_notice_before_paging_or_omitting_an_oversized_row() {
    use opencode_core::agent::{MAX_TOOL_OUTPUT_BYTES, MAX_TOOL_OUTPUT_LINES};
    let h = Harness::new(AgentMode::Plan);
    let tool = ReadTool::for_agent();
    let path = "notes/Ian's.txt";
    let actual = "notes/Ian’s.txt";
    h.write_fixture(actual, "line\n".repeat(MAX_TOOL_OUTPUT_LINES + 3));
    let out = tool.execute(json!({"path":path}), &h.ctx).await.unwrap();
    assert_eq!(out.content.lines().count(), MAX_TOOL_OUTPUT_LINES);
    assert!(out
        .content
        .starts_with("[Read matching workspace path \"notes/Ian’s.txt\"]"));
    assert!(!out.content.contains(&normalize_path(h.root())));
    assert_eq!(out.metadata["next_offset"], MAX_TOOL_OUTPUT_LINES - 1);
    let tail = tool
        .execute(
            json!({"path":path,"offset":out.metadata["next_offset"]}),
            &h.ctx,
        )
        .await
        .unwrap();
    assert!(tail
        .content
        .contains(&format!("{}: line", MAX_TOOL_OUTPUT_LINES - 1)));
    assert!(!tail.truncated);
    h.write_fixture(
        actual,
        format!("{}\nlast\n", "y".repeat(MAX_TOOL_OUTPUT_BYTES - 108)),
    );
    let long = tool.execute(json!({"path":path}), &h.ctx).await.unwrap();
    assert!(long.content.len() <= MAX_TOOL_OUTPUT_BYTES);
    assert_eq!(long.metadata["lines_omitted"], 1);
    assert!(long.content.contains("2: last\n"));
    h.write_fixture(actual, "");
    let empty = tool.execute(json!({"path":path}), &h.ctx).await.unwrap();
    assert!(empty.content.contains("notes/Ian’s.txt") && empty.content.contains("[End of file."));
}

#[tokio::test]
async fn read_alternate_rechecks_spelling_policy_and_file_during_permission_changes() {
    struct DuringApproval {
        parent: PathBuf,
        effect: &'static str,
        cancel: CancellationToken,
        seen: AtomicBool,
    }
    const REQUESTED: &str = "Copy 1.txt";
    const ALTERNATE: &str = "Copy\u{202f}1.txt";
    #[async_trait]
    impl PermissionRequester for DuringApproval {
        fn is_explicitly_denied(&self, _: PermissionAction, target: &str) -> bool {
            self.seen.load(Ordering::SeqCst)
                && match self.effect {
                    "deny_candidate" => target.ends_with(ALTERNATE),
                    "deny_original" => target.ends_with(REQUESTED),
                    _ => false,
                }
        }
        async fn request(
            &self,
            req: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            let candidate = self.parent.join(ALTERNATE);
            if req.target == normalize_path(&candidate) {
                assert!(
                    !self.seen.swap(true, Ordering::SeqCst),
                    "asked about a stale candidate again"
                );
                match self.effect {
                    "exact" => std::fs::write(self.parent.join(REQUESTED), "exact").unwrap(),
                    "ambiguous" => {
                        std::fs::write(self.parent.join("Copy\u{a0}1.txt"), "other").unwrap()
                    }
                    "ignored" => std::fs::write(self.parent.join(".gitignore"), ALTERNATE).unwrap(),
                    "new_rule" => std::fs::write(self.parent.join(".ignore"), ALTERNATE).unwrap(),
                    "replaced" => std::fs::write(candidate, "REPLACED FILE").unwrap(),
                    "same_size" => {
                        let times = candidate.metadata().unwrap();
                        std::fs::rename(&candidate, self.parent.join("first-version")).unwrap();
                        std::fs::write(&candidate, "CHANGED").unwrap();
                        let file = std::fs::OpenOptions::new()
                            .write(true)
                            .open(candidate)
                            .unwrap();
                        let stamp =
                            std::fs::FileTimes::new().set_modified(times.modified().unwrap());
                        #[cfg(windows)]
                        let stamp = {
                            use std::os::windows::fs::FileTimesExt;
                            stamp.set_created(times.created().unwrap())
                        };
                        file.set_times(stamp).unwrap();
                    }
                    "cancel" => self.cancel.cancel(),
                    #[cfg(unix)]
                    "link" => {
                        std::fs::remove_file(&candidate).unwrap();
                        std::os::unix::fs::symlink(self.parent.join("secret"), candidate).unwrap();
                    }
                    "deny_candidate" | "deny_original" => {}
                    _ => unreachable!(),
                }
            }
            Ok(PermissionDecision::Allow)
        }
    }
    for effect in [
        "exact",
        "ambiguous",
        "ignored",
        "new_rule",
        "replaced",
        "same_size",
        "cancel",
        "deny_candidate",
        "deny_original",
        #[cfg(unix)]
        "link",
    ] {
        let mut h = Harness::new(AgentMode::Build);
        let path = h.write_fixture(ALTERNATE, "PRIVATE");
        h.write_fixture("secret", "DO NOT READ");
        h.write_fixture(".gitignore", "other");
        let permissions = Arc::new(DuringApproval {
            parent: h.root().to_owned(),
            effect,
            cancel: h.ctx.cancel.clone(),
            seen: AtomicBool::new(false),
        });
        h.ctx.permission_requester = permissions.clone();
        let err = ReadTool::for_agent()
            .execute(json!({"path":REQUESTED}), &h.ctx)
            .await
            .unwrap_err();
        assert!(permissions.seen.load(Ordering::SeqCst), "{effect}");
        if effect == "cancel" {
            assert!(matches!(err, ToolError::Cancelled));
        } else {
            assert!(
                matches!(err, ToolError::NotFound(ref message) if *message==normalize_path(&h.resolve(REQUESTED))),
                "{effect}: {err}"
            );
        }
        assert!(h.tracker.get(&path).is_none());
        assert!(h.tracker.get(&h.resolve(REQUESTED)).is_none());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn read_alternate_never_follows_or_ignores_equivalent_links() {
    use std::os::unix::fs::symlink;
    let outside = tempfile::tempdir().unwrap();
    let external = outside.path().join("file");
    std::fs::write(&external, "PRIVATE").unwrap();
    for variant in ["external", "internal", "ambiguous", "parent"] {
        let h = Harness::new(AgentMode::Plan);
        let file = h.write_fixture("src/secret", "PRIVATE");
        let actual = h.resolve("src/Copy\u{a0}1.txt");
        let mut request = "src/Copy 1.txt";
        match variant {
            "external" => symlink(&external, &actual).unwrap(),
            "internal" => symlink(&file, &actual).unwrap(),
            "ambiguous" => {
                symlink(&external, &actual).unwrap();
                h.write_fixture("src/Copy\u{202f}1.txt", "ignored");
            }
            "parent" => {
                symlink(h.resolve("src"), h.resolve("alias")).unwrap();
                std::fs::write(&actual, "PRIVATE").unwrap();
                request = "alias/Copy 1.txt";
            }
            _ => unreachable!(),
        }
        assert_eq!(
            missing_agent_read(&h, request).await,
            normalize_path(&h.resolve(request))
        );
        assert!(h
            .permissions
            .requests()
            .iter()
            .all(|(_, name)| !name.contains(['\u{a0}', '\u{202f}'])));
        assert!(h.tracker.get(&actual).is_none());
    }
}

#[tokio::test]
async fn read_hints_rank_names_and_point_to_the_first_missing_directory() {
    let h = Harness::new(AgentMode::Plan);
    for name in [
        "widget.ts",
        "widget-test.js",
        "widger.js",
        "widge.js",
        "unrelated.js",
    ] {
        h.write_fixture(&format!("src/{name}"), "PRIVATE");
    }
    let miss = missing_agent_read(&h, "src/widget.js").await;
    let suggestions: Vec<_> = miss.lines().skip(2).collect();
    assert_eq!(
        suggestions,
        ["src/widget.ts", "src/widget-test.js", "src/widge.js"]
    );
    assert!(!miss.contains("PRIVATE"));
    let requests = h.permissions.requests();
    assert_eq!(requests.len(), 5);
    assert!(requests
        .iter()
        .all(|(action, _)| *action == PermissionAction::Read));
    assert_eq!(requests[1].1, normalize_path(&h.resolve("src")));
    h.write_fixture("src/engine/main.rs", "PRIVATE");
    h.write_fixture("src/engines", "not a directory");
    let miss = missing_agent_read(&h, "src/engne/main.rs").await;
    assert!(miss.ends_with("src/engine/"), "{miss}");
    assert!(!miss.contains("engines"));
}

#[tokio::test]
async fn read_hints_hide_ignored_dotfiles_and_denied_candidates() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture(".gitignore", "src/notes.tmp\nprivate/\n");
    h.write_fixture("src/.ignore", "notes.log\n");
    for name in [
        "notes.tmp",
        "notes.log",
        ".notes.txt",
        "notes.yaml",
        "notes.md",
    ] {
        h.write_fixture(&format!("src/{name}"), "SECRET");
    }
    h.permissions.deny_target_containing("notes.yaml");
    let miss = missing_agent_read(&h, "src/notes.txt").await;
    assert_eq!(miss.lines().skip(2).collect::<Vec<_>>(), ["src/notes.md"]);
    assert!(!miss.contains("SECRET"));
    let requests = h.permissions.requests();
    for hidden in ["notes.tmp", "notes.log", ".notes.txt"] {
        assert!(
            requests.iter().all(|(_, name)| !name.ends_with(hidden)),
            "{requests:?}"
        );
    }
    h.write_fixture("private/notes.yaml", "SECRET");
    let miss = missing_agent_read(&h, "private/notes.txt").await;
    assert_eq!(miss, normalize_path(&h.resolve("private/notes.txt")));
}

#[tokio::test]
async fn read_hints_do_not_disclose_candidates_before_listing_approval() {
    struct DenyDirectory(String, Mutex<Vec<String>>);
    #[async_trait]
    impl PermissionRequester for DenyDirectory {
        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            self.1.lock().unwrap().push(request.target.clone());
            Ok(if request.target == self.0 {
                PermissionDecision::Deny
            } else {
                PermissionDecision::Allow
            })
        }
    }
    let mut h = Harness::new(AgentMode::Explore);
    h.write_fixture("src/password.yaml", "SECRET");
    let directory = normalize_path(&h.resolve("src"));
    let perms = Arc::new(DenyDirectory(directory.clone(), Mutex::new(Vec::new())));
    h.ctx.permission_requester = perms.clone();
    let requested = normalize_path(&h.resolve("src/password.txt"));
    assert_eq!(missing_agent_read(&h, "src/password.txt").await, requested);
    assert_eq!(*perms.1.lock().unwrap(), [requested, directory]);
}

#[cfg(unix)]
#[tokio::test]
async fn read_hints_skip_links_and_fail_closed_on_unsafe_ignore_files() {
    let h = Harness::new(AgentMode::Build);
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), h.root().join("notes.dir")).unwrap();
    h.write_fixture("notes.md", "ok");
    let miss = missing_agent_read(&h, "notes.txt").await;
    assert!(miss.ends_with("notes.md"));
    assert!(!miss.contains("notes.dir"));
    std::os::unix::fs::symlink(outside.path(), h.root().join(".ignore")).unwrap();
    assert_eq!(
        missing_agent_read(&h, "notes.txt").await,
        normalize_path(&h.resolve("notes.txt"))
    );
}

#[tokio::test]
async fn read_hints_fail_closed_on_oversized_policy_without_changing_direct_reads() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("notes.md", "SECRET");
    h.write_fixture(".gitignore", "# ignored\n".repeat(8000));
    let expected = normalize_path(&h.resolve("notes.txt"));
    assert_eq!(missing_agent_read(&h, "notes.txt").await, expected);
    let count = h.permissions.requests().len();
    let result = ReadTool::new()
        .execute(json!({"path":"notes.txt"}), &h.ctx)
        .await;
    assert!(matches!(result,Err(ToolError::NotFound(miss)) if miss==expected));
    assert_eq!(h.permissions.requests().len(), count + 1);
}

// Use this test binary as a real installed, platform-native formatter. Only
// the explicit child invocation gets a mode and a staged draft in its cwd.
#[test]
fn formatter_child_process() {
    let Some(mode) = std::env::var_os("TRUONGCODE_TEST_FORMAT") else {
        return;
    };
    assert_eq!(std::env::var_os("FORMATTER_API_KEY"), None);
    assert!(std::env::args().any(|arg| arg == "draft.txt"));
    let draft = Path::new("draft.txt");
    let input = std::fs::read_to_string(draft).unwrap();
    match mode.to_str().unwrap() {
        "uppercase" => std::fs::write(draft, input.to_ascii_uppercase()).unwrap(),
        "empty" => std::fs::write(draft, "").unwrap(),
        "large" => std::fs::write(draft, vec![b'q'; 4 * 1024 * 1024 + 1]).unwrap(),
        "binary" => std::fs::write(draft, [255]).unwrap(),
        "fail" => {
            std::fs::write(draft, "partial").unwrap();
            eprintln!("diagnostic from private program");
            std::process::exit(1);
        }
        "wait" => std::thread::sleep(std::time::Duration::from_secs(30)),
        "external" => {
            // Simulate a simultaneous save by another editor during formatting.
            let other = std::env::var_os("TRUONGCODE_TEST_EXTERNAL").unwrap();
            std::fs::write(other, "concurrent").unwrap();
            std::fs::write(draft, "formatted").unwrap();
        }
        _ => panic!("unknown mode"),
    }
}

fn test_formatter(mode: &str) -> opencode_tools::formatter::Formatter {
    opencode_tools::formatter::Formatter {
        name: mode.into(),
        extensions: vec!["txt".into()],
        command: vec![
            std::env::current_exe().unwrap().to_str().unwrap().into(),
            "--exact".into(),
            "formatter_child_process".into(),
            "$FILE".into(),
        ],
        timeout: std::time::Duration::from_secs(10),
        environment: [
            ("TRUONGCODE_TEST_FORMAT".into(), mode.into()),
            ("FORMATTER_API_KEY".into(), "private".into()),
        ]
        .into_iter()
        .collect(),
    }
}

#[tokio::test]
async fn identical_write_is_idempotent_without_publishing_an_empty_change() {
    let mut h = Harness::new(AgentMode::Build);
    let path = h.write_fixture("notes.txt", "\u{feff}current\r\n");
    let lsp = h.enable_lsp();
    let result = WriteTool::new()
        .execute(json!({"path":"notes.txt","content":"current\r\n"}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(h.read_fixture("notes.txt"), "\u{feff}current\r\n");
    assert!(result.content.starts_with("Unchanged notes.txt"));
    assert_eq!(result.metadata["bytes"], "\u{feff}current\r\n".len());
    assert_eq!(result.metadata["created"], false);
    assert_eq!(result.metadata["changed"], false);
    assert!(result.diff.is_none() && !result.truncated);
    assert!(lsp.calls().is_empty());
    assert_eq!(
        h.tracker.get(&path).unwrap().hash,
        hash_of("\u{feff}current\r\n".as_bytes())
    );
    let created = WriteTool::new()
        .execute(json!({"path":"new.txt","content":""}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(created.metadata["created"], true);
    assert_eq!(created.metadata["changed"], true);
    assert!(created.diff.unwrap().contains("+++ b/new.txt"));
    assert!(h.exists("new.txt"));
}

#[tokio::test]
async fn formatter_restoring_the_original_bytes_cannot_claim_an_edit() {
    use opencode_tools::formatter::Formatters;
    let mut h = Harness::new(AgentMode::Build);
    let path = h.write_fixture("source.txt", "\u{feff}SAME\r\n");
    read_file(&h, "source.txt").await;
    let hash = h.tracker.get(&path).unwrap().hash;
    let lsp = h.enable_lsp();
    let error = EditTool::new()
        .with_formatters(Formatters::new(vec![test_formatter("uppercase")]))
        .execute(
            json!({"path":"source.txt","oldString":"SAME","newString":"same"}),
            &h.ctx,
        )
        .await
        .unwrap_err();
    assert!(expect_invalid_input(error).contains("formatting leaves source.txt unchanged"));
    assert_eq!(h.read_fixture("source.txt"), "\u{feff}SAME\r\n");
    assert_eq!(h.tracker.get(&path).unwrap().hash, hash);
    assert!(lsp.calls().is_empty());
}

#[tokio::test]
async fn patch_rejects_identical_and_cancelled_out_changes_without_undo_or_tracking() {
    let mut h = Harness::new(AgentMode::Build);
    let unchanged = h.write_fixture("keep.txt", "one\n");
    let lsp = h.enable_lsp();
    for body in [
        "*** Update File: keep.txt\n@@\n-one\n+one",
        "*** Update File: keep.txt\n@@\n-one\n+two\n*** Update File: keep.txt\n@@\n-two\n+one",
        "*** Add File: transient.txt\n+temporary\n*** Delete File: transient.txt",
    ] {
        let patch = format!("*** Begin Patch\n{body}\n*** End Patch");
        let error = ApplyPatchTool::new()
            .execute(json!({"patchText":patch}), &h.ctx)
            .await
            .unwrap_err();
        assert!(expect_invalid_input(error).contains("leaves all files unchanged"));
    }
    assert_eq!(h.read_fixture("keep.txt"), "one\n");
    assert!(!h.exists("transient.txt"));
    assert!(h.tracker.get(&unchanged).is_none());
    assert!(h.snapshots.calls().is_empty() && lsp.calls().is_empty());
    assert_eq!(h.permissions.requests().len(), 3);
}

#[tokio::test]
async fn patch_reports_and_snapshots_only_net_changes_but_rechecks_every_approved_input() {
    use opencode_tools::formatter::Formatters;
    for race in [false, true] {
        let mut h = Harness::new(AgentMode::Build);
        let keep = h.write_fixture("keep.txt", "UPPER\n");
        let changed = h.write_fixture("other.txt", "before\n");
        let lsp = h.enable_lsp();
        if race {
            let same = keep.clone();
            *h.snapshots.before_return.lock().unwrap() = Some(Box::new(move || {
                std::fs::write(same, "external save\n").unwrap();
            }));
        }
        let patch="*** Begin Patch\n*** Update File: keep.txt\n@@\n-UPPER\n+upper\n*** Update File: other.txt\n@@\n-before\n+after\n*** End Patch";
        let output = ApplyPatchTool::new()
            .with_formatters(Formatters::new(vec![test_formatter("uppercase")]))
            .execute(json!({"patch":patch}), &h.ctx)
            .await;
        let calls = h.snapshots.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].paths, std::slice::from_ref(&changed));
        assert!(h.tracker.get(&keep).is_none());
        assert_eq!(
            h.permissions
                .requests()
                .iter()
                .filter(|(a, _)| *a == PermissionAction::Edit)
                .count(),
            2
        );
        if race {
            assert!(matches!(output, Err(ToolError::StaleFile(_))));
            assert_eq!(h.read_fixture("keep.txt"), "external save\n");
            assert_eq!(h.read_fixture("other.txt"), "before\n");
            assert!(lsp.calls().is_empty() && h.tracker.get(&changed).is_none());
        } else {
            let output = output.unwrap();
            assert_eq!(h.read_fixture("keep.txt"), "UPPER\n");
            assert_eq!(h.read_fixture("other.txt"), "AFTER\n");
            assert!(output.content.lines().next() == Some("Applied patch to 1 file"));
            assert_eq!(output.metadata["files"], json!([normalize_path(&changed)]));
            assert_eq!(output.metadata["modified"], output.metadata["files"]);
            assert_eq!(output.metadata["unchanged"], json!([normalize_path(&keep)]));
            let diff = output.diff.unwrap();
            assert!(diff.contains("+AFTER") && !diff.contains("keep.txt"));
            assert_eq!(lsp.calls(), std::slice::from_ref(&changed));
            assert_eq!(h.tracker.get(&changed).unwrap().hash, hash_of(b"AFTER\n"));
        }
    }
}

#[tokio::test]
async fn formatter_write_edit_and_patch_share_final_bytes_diff_tracker_and_diagnostics() {
    use opencode_tools::formatter::Formatters;
    let mut h = Harness::new(AgentMode::Build);
    let lsp = h.enable_lsp();
    let formats = Formatters::new(vec![test_formatter("uppercase")]);
    let write = WriteTool::new().with_formatters(formats.clone());
    let edit = EditTool::new().with_formatters(formats.clone());
    let patch = ApplyPatchTool::new().with_formatters(formats);
    let result = write
        .execute(
            json!({"path":"nested/a file.TXT","content":"\u{feff}alpha\r\n"}),
            &h.ctx,
        )
        .await
        .unwrap();
    let path = h.resolve("nested/a file.TXT");
    assert_eq!(h.read_fixture("nested/a file.TXT"), "\u{feff}ALPHA\r\n");
    assert!(result.content.contains("Formatted 1 file with uppercase"));
    assert!(result.diff.unwrap().contains("+\u{feff}ALPHA"));
    assert_eq!(
        h.tracker.get(&path).unwrap().hash,
        hash_of("\u{feff}ALPHA\r\n".as_bytes())
    );
    let result = edit
        .execute(
            json!({"path":"nested/a file.TXT","old_string":"ALPHA","new_string":"beta"}),
            &h.ctx,
        )
        .await
        .unwrap();
    assert!(result.diff.unwrap().contains("+\u{feff}BETA"));
    assert_eq!(h.read_fixture("nested/a file.TXT"), "\u{feff}BETA\r\n");
    h.write_fixture("move.src", "moved\n");
    h.write_fixture("remove.txt", "delete me\n");
    let text="*** Begin Patch\n*** Update File: move.src\n*** Move to: destination.txt\n*** Delete File: remove.txt\n*** Add File: other.txt\n+new\n*** Add File: untouched.md\n+same\n*** End Patch";
    let result = patch.execute(json!({"patch": text}), &h.ctx).await.unwrap();
    assert!(result.content.contains("Formatted 2 files with uppercase"));
    let diff = result.diff.unwrap();
    assert!(diff.contains("+NEW") && diff.contains("+MOVED"), "{diff}");
    assert_eq!(h.read_fixture("other.txt"), "NEW\n");
    assert_eq!(h.read_fixture("destination.txt"), "MOVED\n");
    assert_eq!(h.read_fixture("untouched.md"), "same\n");
    assert!(!h.exists("move.src") && !h.exists("remove.txt"));
    assert_eq!(
        h.tracker.get(&h.resolve("other.txt")).unwrap().hash,
        hash_of(b"NEW\n")
    );
    assert_eq!(h.snapshots.calls().len(), 3);
    assert!(lsp.calls().contains(&path));
    assert_eq!(
        h.permissions
            .requests()
            .iter()
            .filter(|(a, _)| *a == PermissionAction::Shell)
            .count(),
        4
    );
}

#[tokio::test]
async fn formatter_failures_never_commit_partial_output_and_approval_denial_stops_fallback() {
    use opencode_tools::formatter::Formatters;
    let h = Harness::new(AgentMode::Build);
    let mut slow = test_formatter("wait");
    slow.timeout = std::time::Duration::from_millis(50);
    let write = WriteTool::new().with_formatters(Formatters::new(vec![
        test_formatter("fail"),
        test_formatter("empty"),
        test_formatter("binary"),
        test_formatter("large"),
        slow,
    ]));
    let output = write
        .execute(json!({"path":"safe.txt","content":"original"}), &h.ctx)
        .await
        .unwrap();
    assert!(output.content.contains("Formatting skipped"));
    assert!(output.content.contains("The formatter timed out."));
    assert_eq!(output.content.matches("Formatting skipped").count(), 1);
    assert!(!output.content.contains("private"));
    assert_eq!(h.read_fixture("safe.txt"), "original");
    assert_eq!(h.permissions.requests().len(), 6);
    let write = WriteTool::new().with_formatters(Formatters::new(vec![
        test_formatter("fail"),
        test_formatter("uppercase"),
    ]));
    let result = write
        .execute(json!({"path":"fallback.txt","content":"fallback"}), &h.ctx)
        .await
        .unwrap();
    assert!(result.content.contains("Formatted 1 file with uppercase."));
    assert!(!result.content.contains("skipped") && !result.content.contains("failed"));
    assert_eq!(h.read_fixture("fallback.txt"), "FALLBACK");
    h.permissions.deny_target_containing("[formatter ");
    let before = h.permissions.requests().len();
    let result = write
        .execute(json!({"path":"denied.txt","content":"original"}), &h.ctx)
        .await
        .unwrap();
    assert!(result.content.contains("Formatting was not authorized."));
    assert!(!result.content.contains("fail"));
    assert_eq!(h.permissions.requests().len(), before + 2);
    let prompts = h.permissions.requests();
    let (action, target) = prompts.last().unwrap();
    assert_eq!(*action, PermissionAction::Shell);
    assert!(target.contains("[formatter fail on .txt]"));
    assert!(!target.contains("formatter_child_process"));
    assert_eq!(h.read_fixture("denied.txt"), "original");
}

#[tokio::test]
async fn formatter_reports_only_the_final_safe_reason_for_each_file() {
    use opencode_tools::formatter::Formatters;
    let h = Harness::new(AgentMode::Build);
    let mut missing = test_formatter("private");
    missing.command[0] = h
        .resolve("private-missing.exe")
        .to_string_lossy()
        .into_owned();
    for (index, (mode, reason)) in [
        (None, "No eligible formatter executable was found."),
        (Some("fail"), "The formatter failed."),
        (Some("empty"), "The formatter returned unusable output."),
        (Some("large"), "The formatter returned unusable output."),
        (Some("binary"), "The formatter returned unusable output."),
    ]
    .into_iter()
    .enumerate()
    {
        let path = format!("safe-{index}.txt");
        let mut commands: Vec<_> = mode.into_iter().map(test_formatter).collect();
        commands.push(missing.clone());
        let result = WriteTool::new()
            .with_formatters(Formatters::new(commands))
            .execute(json!({"path":path,"content":"keep"}), &h.ctx)
            .await
            .unwrap();
        assert_eq!(h.read_fixture(&path), "keep");
        assert!(result.content.contains(reason), "{}", result.content);
        assert_eq!(result.content.matches("Formatting skipped").count(), 1);
        assert!(!result.content.contains("private"));
        assert!(!result.content.contains("formatter_child_process"));
    }
    assert_eq!(
        h.permissions
            .requests()
            .iter()
            .filter(|(a, _)| *a == PermissionAction::Shell)
            .count(),
        4
    );
}

#[tokio::test]
async fn formatter_patch_groups_changed_unchanged_and_unavailable_files() {
    use opencode_tools::formatter::Formatters;
    let h = Harness::new(AgentMode::Build);
    let mut missing = test_formatter("private");
    missing.extensions = vec!["xyz".into()];
    missing.command[0] = h
        .resolve("private-missing.exe")
        .to_string_lossy()
        .into_owned();
    let result = ApplyPatchTool::new()
        .with_formatters(Formatters::new(vec![test_formatter("uppercase"),missing]))
        .execute(json!({"patch":"*** Begin Patch\n*** Add File: a.txt\n+hello\n*** Add File: b.txt\n+HELLO\n*** Add File: c.xyz\n+one\n*** Add File: d.xyz\n+two\n*** Add File: e.md\n+skip\n*** End Patch"}), &h.ctx)
        .await
        .unwrap();
    assert!(result.content.contains("Formatted 1 file with uppercase."));
    assert!(result.content.contains("uppercase left 1 file unchanged."));
    assert!(result
        .content
        .contains("Formatting skipped for 2 files. No eligible formatter executable was found."));
    assert_eq!(result.content.matches("Formatting skipped").count(), 1);
    assert!(!result.content.contains("private"));
    assert_eq!(h.read_fixture("a.txt"), "HELLO\n");
    assert_eq!(h.read_fixture("b.txt"), "HELLO\n");
    assert_eq!(h.read_fixture("c.xyz"), "one\n");
    assert_eq!(h.read_fixture("d.xyz"), "two\n");
    assert_eq!(h.read_fixture("e.md"), "skip\n");
}

#[tokio::test]
async fn formatter_never_overwrites_a_concurrent_save_or_runs_after_cancel() {
    use opencode_tools::formatter::Formatters;
    let h = Harness::new(AgentMode::Build);
    let mut formatter = test_formatter("external");
    let path = h.write_fixture("a.txt", "before");
    formatter.environment.insert(
        "TRUONGCODE_TEST_EXTERNAL".into(),
        path.to_str().unwrap().into(),
    );
    let write = WriteTool::new().with_formatters(Formatters::new(vec![formatter]));
    let changed = write
        .execute(json!({"path":"a.txt","content":"proposal"}), &h.ctx)
        .await
        .unwrap_err();
    assert!(matches!(changed, ToolError::StaleFile(_)));
    assert_eq!(h.read_fixture("a.txt"), "concurrent");
    let write = WriteTool::new().with_formatters(Formatters::new(vec![test_formatter("wait")]));
    let cancel = h.ctx.cancel.clone();
    let (result, ()) = tokio::join!(
        write.execute(json!({"path":"cancel.txt","content":"draft"}), &h.ctx),
        async {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            cancel.cancel();
        }
    );
    assert_eq!(result.unwrap_err(), ToolError::Cancelled);
    assert!(!h.exists("cancel.txt"));
}

#[cfg(unix)]
#[tokio::test]
async fn formatter_pipe_filter_round_trips_more_than_one_pipe_buffer() {
    use opencode_tools::formatter::Formatters;
    let h = Harness::new(AgentMode::Build);
    let mut filter = test_formatter("pipe");
    filter.command = vec!["/usr/bin/tr".into(), "a-z".into(), "A-Z".into()];
    let write = WriteTool::new().with_formatters(Formatters::new(vec![filter]));
    let input = "foo\n".repeat(48_000);
    write
        .execute(json!({"path":"large.txt","content":input}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(h.read_fixture("large.txt"), input.to_ascii_uppercase());
}

#[tokio::test]
async fn consent_previews_use_only_submitted_bytes_and_leave_denied_files_untouched() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("protected.txt", "HIDDEN_DISK_TEXT\n");
    h.permissions.deny_target_containing("protected.txt");
    let write = WriteTool::new()
        .execute(
            json!({"path":"protected.txt","content":"header\nnew material\n"}),
            &h.ctx,
        )
        .await;
    let edit=EditTool::new().execute(json!({"path":"protected.txt","oldString":"remove","newString":"replacement\n","replaceAll":true}),&h.ctx).await;
    let delete = ApplyPatchTool::new()
        .execute(
            json!({"patch":"*** Begin Patch\n*** Delete File: protected.txt\n*** End Patch"}),
            &h.ctx,
        )
        .await;
    for result in [write, edit, delete] {
        assert!(matches!(
            result,
            Err(ToolError::PermissionDenied {
                action: PermissionAction::Edit,
                ..
            })
        ));
    }
    let previews = h.permissions.previews.lock().unwrap();
    let text = |i: usize| previews[i].as_deref().unwrap();
    assert!(text(0).contains("Write entire file"));
    assert!(text(0).ends_with("+ header\n+ new material"));
    assert!(text(1).contains("Replace every match"));
    assert!(text(1).contains("- remove"));
    assert!(text(1).ends_with("+ replacement"));
    assert!(text(2).ends_with("Delete protected.txt"));
    assert!(previews
        .iter()
        .flatten()
        .all(|s| !s.contains("HIDDEN_DISK_TEXT")));
    assert!(h.snapshots.calls().is_empty());
    assert_eq!(h.read_fixture("protected.txt"), "HIDDEN_DISK_TEXT\n");
}

#[tokio::test]
async fn per_path_previews_include_both_sides_of_a_move_and_never_mix_unrelated_files() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("old.txt", "before\n");
    h.permissions.deny_target_containing("blocked.txt");
    let patch="*** Begin Patch\n*** Update File: old.txt\n*** Move to: new.txt\n@@\n-before\n+after\n*** Add File: blocked.txt\n+separate\n*** End Patch";
    let error = ApplyPatchTool::new()
        .execute(json!({"patchText":patch}), &h.ctx)
        .await
        .unwrap_err();
    assert!(matches!(error, ToolError::PermissionDenied { .. }));
    let previews = h.permissions.previews.lock().unwrap();
    assert_eq!(previews.len(), 3);
    for item in &previews[..2] {
        let detail = item.as_deref().unwrap();
        assert!(detail.contains("Move from old.txt\nMove to new.txt"));
        assert!(detail.contains("- before\n+ after"));
        assert!(!detail.contains("separate"));
    }
    let last = previews[2].as_deref().unwrap();
    assert!(last.contains("Create blocked.txt"));
    assert!(last.contains("+ separate"));
    assert!(!last.contains("before"));
    assert!(h.snapshots.calls().is_empty());
    assert!(!h.exists("new.txt") && !h.exists("blocked.txt"));
    assert_eq!(h.read_fixture("old.txt"), "before\n");
}

#[tokio::test]
async fn unified_proposal_shows_all_hunks_for_the_same_file_before_validation() {
    let h = Harness::new(AgentMode::Build);
    h.permissions.deny_target_containing("large.txt");
    let patch="--- a/large.txt\n+++ b/large.txt\n@@ -1 +1 @@\n-one\n+first\n@@ -99 +99 @@\n-last\n+final\n";
    let error = ApplyPatchTool::new()
        .execute(json!({"patch":patch}), &h.ctx)
        .await
        .unwrap_err();
    assert!(matches!(error, ToolError::PermissionDenied { .. }));
    let previews = h.permissions.previews.lock().unwrap();
    assert_eq!(previews.len(), 1);
    let detail = previews[0].as_deref().unwrap();
    assert!(detail.contains("@@ line 1,"));
    assert!(detail.contains("- one\n+ first"));
    assert!(detail.contains("@@ line 99,"));
    assert!(detail.contains("- last\n+ final"));
    assert!(!h.exists("large.txt"));
    assert!(h.snapshots.calls().is_empty());
}

#[tokio::test]
async fn successful_edit_does_not_implicitly_reopen_a_read_denied_file_for_diagnostics() {
    struct NoPrivateRead;
    #[async_trait]
    impl PermissionRequester for NoPrivateRead {
        fn is_explicitly_denied(&self, action: PermissionAction, target: &str) -> bool {
            action == PermissionAction::Read && target.ends_with("/private-src")
        }
        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            assert_eq!(request.action, PermissionAction::Edit);
            Ok(PermissionDecision::Allow)
        }
    }
    let mut h = Harness::new(AgentMode::Build);
    h.ctx.permission_requester = Arc::new(NoPrivateRead);
    let lsp = h.enable_lsp();
    for path in ["private-src/file.rs", "public/file.rs"] {
        WriteTool::new()
            .execute(json!({"path":path,"content":"fn written() {}"}), &h.ctx)
            .await
            .unwrap();
        assert_eq!(h.read_fixture(path), "fn written() {}");
    }
    assert_eq!(lsp.calls(), vec![h.root().join("public/file.rs")]);
}

#[tokio::test]
async fn git_pure_rename_pairs_both_permissions_and_preserves_the_exact_bytes() {
    let h = Harness::new(AgentMode::Build);
    let old = h.write_fixture("old name.txt", b"one\r\ntwo");
    let new = h.resolve("sub/new name.txt");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o750)).unwrap();
    }
    let patch = ApplyPatchTool::new();
    let args = json!({"patch":"diff --git a/old name.txt b/sub/new name.txt\nsimilarity index 100%\nrename from old name.txt\nrename to sub/new name.txt\n"});
    let paths = patch.affected_paths(&args);
    assert_eq!(paths.len(), 2);
    assert!(paths[0].ends_with("old name.txt") && paths[1].ends_with("sub/new name.txt"));
    patch.execute(args, &h.ctx).await.unwrap();
    assert!(!old.exists());
    assert_eq!(std::fs::read(&new).unwrap(), b"one\r\ntwo");
    assert_eq!(
        h.permissions.requests(),
        vec![
            (PermissionAction::Edit, normalize_path(&old)),
            (PermissionAction::Edit, normalize_path(&new))
        ]
    );
    assert_eq!(h.snapshots.calls().len(), 1);
    assert_eq!(h.snapshots.calls()[0].paths, vec![old.clone(), new.clone()]);
    assert!(h.tracker.get(&old).is_none());
    assert_eq!(h.tracker.get(&new).unwrap().hash, hash_of(b"one\r\ntwo"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(new.metadata().unwrap().permissions().mode() & 0o777, 0o750);
    }
}

#[tokio::test]
async fn git_rename_with_edits_accepts_git_output_and_preserves_other_changes() {
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(repo.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", repo.path().join("absent.gitconfig"))
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .args([
                "-c",
                "core.autocrlf=false",
                "-c",
                "core.quotePath=true",
                "-c",
                "core.hooksPath=.git/hooks-disabled",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    git(&["init", "-q", "--template=", "."]);
    let before = "same line\nanother same line\nsame third line\nremove\nlast common line\n";
    let after = before.replace("remove", "add");
    let old = "old name.md";
    let new = "new name.md";
    std::fs::write(repo.path().join(old), before).unwrap();
    std::fs::write(repo.path().join("other.md"), "old\n").unwrap();
    git(&["add", "--all"]);
    let tree = git(&["write-tree"]);
    std::fs::remove_file(repo.path().join(old)).unwrap();
    std::fs::write(repo.path().join(new), &after).unwrap();
    std::fs::write(repo.path().join("other.md"), "updated\n").unwrap();
    git(&["add", "--all"]);
    let diff = git(&[
        "diff",
        "--cached",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--find-renames",
        tree.trim(),
        "--",
    ]);
    assert!(
        diff.contains("rename from old name.md") && diff.contains("rename to new name.md"),
        "{diff}"
    );
    let h = Harness::new(AgentMode::Build);
    h.write_fixture(old, before);
    h.write_fixture("other.md", "old\n");
    let args = json!({"patch":diff});
    ApplyPatchTool::new().execute(args, &h.ctx).await.unwrap();
    assert!(!h.exists(old));
    assert_eq!(h.read_fixture(new), after);
    assert_eq!(h.read_fixture("other.md"), "updated\n");
    assert_eq!(h.snapshots.calls().len(), 1);
    assert_eq!(h.permissions.requests().len(), 3);
}

#[tokio::test]
async fn git_renames_decode_quoted_utf8_without_split_or_retarget() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("guide-東京.txt", "old\n");
    let diff = r#"diff --git "a/guide-\346\235\261\344\272\254.txt" b/directory b/name.txt
similarity index 60%
rename from "guide-\346\235\261\344\272\254.txt"
rename to directory b/name.txt
index 1234..6789 100644
--- "a/guide-\346\235\261\344\272\254.txt"
+++ b/directory b/name.txt
@@ -1 +1 @@
-old
+new
"#;
    ApplyPatchTool::new()
        .execute(json!({"patch":diff}), &h.ctx)
        .await
        .unwrap();
    assert!(!h.exists("guide-東京.txt"));
    assert_eq!(h.read_fixture("directory b/name.txt"), "new\n");
}

#[tokio::test]
async fn git_rename_unknown_or_conflicting_operations_never_partially_apply() {
    for suffix in [
        "diff --git a/x b/y\nsimilarity index 100%\nrename from x\n",
        "diff --git a/x b/y\nsimilarity index 100%\nrename from x\nrename to z\n",
        "diff --git a/x b/y\nsimilarity index 80%\nrename from x\nrename to y\n",
        "diff --git a/x b/y\nrename from x\nrename to y\n--- a/x\n+++ b/z\n@@ -1 +1 @@\n-old\n+new\n",
        "diff --git a/x b/y\nsimilarity index 100%\ncopy from x\ncopy to y\n",
        "diff --git a/x b/x\nold mode 100644\nnew mode 100755\n",
        "diff --git a/x b/x\nBinary files a/x and b/x differ\n",
        "diff --git a/x b/x\nindex aaaa..bbbb 120000\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+link\n",
        "rename from x\nrename to y\n",
        "diff --git a/x b/y\nsimilarity index 100%\nrename from x\nrename to \"\\057other\"\n",
        "diff --git a/x b/y\nsimilarity index 100%\nrename from x\nrename to \"\\300\\277\"\n",
        "--- a/x\tother\n+++ b/x\tother\n@@ -1 +1 @@\n-old\n+new\n",
        "--- a/x\t2026-01-01 00:00:00 data\n+++ b/x\t2026-01-01 00:00:00 data\n@@ -1 +1 @@\n-old\n+new\n",
        "diff --git a/x b/x\n--- a/other\n+++ b/other\n@@ -1 +1 @@\n-old\n+new\n",
    ] {
        let h=Harness::new(AgentMode::Build);
        h.write_fixture("first","old\n");
        h.write_fixture("x","old\n");
        let input=format!("--- a/first\n+++ b/first\n@@ -1 +1 @@\n-old\n+new\n{suffix}");
        let args=json!({"patch":input});
        let tool=ApplyPatchTool::new();
        assert!(tool.affected_paths(&args).is_empty(),"{suffix}");
        assert!(tool.execute(args,&h.ctx).await.is_err());
        assert!(h.permissions.requests().is_empty() && h.snapshots.calls().is_empty());
        assert_eq!(h.read_fixture("first"),"old\n");
        assert_eq!(h.read_fixture("x"),"old\n");
        assert!(!h.exists("y"));
    }
}

#[tokio::test]
async fn git_rename_refuses_escapes_denials_stale_sources_and_existing_destinations() {
    let h = Harness::new(AgentMode::Build);
    let x = h.write_fixture("x", "data\n");
    h.write_fixture("taken", "keep");
    let args = |name: &str| json!({"patch":format!("diff --git a/x b/{name}\nsimilarity index 100%\nrename from x\nrename to {name}\n")});
    let tool = ApplyPatchTool::new();
    assert!(tool.execute(args("../outside"), &h.ctx).await.is_err());
    assert!(h.permissions.requests().is_empty());
    h.permissions.deny_target_containing("denied");
    assert!(matches!(
        tool.execute(args("denied"), &h.ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    assert!(tool.execute(args("taken"), &h.ctx).await.is_err());
    h.tracker.record(&x, "stale");
    assert!(matches!(
        tool.execute(args("other"), &h.ctx).await,
        Err(ToolError::StaleFile(_))
    ));
    assert!(h.snapshots.calls().is_empty());
    assert_eq!(h.read_fixture("x"), "data\n");
    assert_eq!(h.read_fixture("taken"), "keep");
    assert!(!h.exists("other") && !h.exists("denied"));
}

#[cfg(unix)]
#[tokio::test]
async fn patch_path_spaces_never_select_a_trimmed_sibling() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("x", "old\n");
    h.write_fixture(" x", "old\n");
    h.write_fixture("x ", "old\n");
    let tool = ApplyPatchTool::new();
    tool.execute(
        json!({"patch":"--- a/x \n+++ b/x \n@@ -1 +1 @@\n-old\n+right\n"}),
        &h.ctx,
    )
    .await
    .unwrap();
    tool.execute(
        json!({"patch":"*** Begin Patch\n*** Update File:  x\n@@\n-old\n+left\n*** End Patch"}),
        &h.ctx,
    )
    .await
    .unwrap();
    assert_eq!(h.read_fixture("x"), "old\n");
    assert_eq!(h.read_fixture(" x"), "left\n");
    assert_eq!(h.read_fixture("x "), "right\n");
}

fn text_replacements() -> [(Box<dyn Tool>, serde_json::Value); 3] {
    [
        (
            Box::new(WriteTool::new()),
            json!({"path":"note","content":"new\n"}),
        ),
        (
            Box::new(EditTool::new()),
            json!({"path":"note","old_string":"old","new_string":"new"}),
        ),
        (
            Box::new(ApplyPatchTool::new()),
            json!({"patch":"--- a/note\n+++ b/note\n@@ -1 +1 @@\n-old\n+new\n"}),
        ),
    ]
}

#[tokio::test]
async fn identical_replacement_during_snapshot_is_not_the_reviewed_file() {
    for (tool, args) in text_replacements() {
        let h = Harness::new(AgentMode::Build);
        let file = h.write_fixture("note", "old\n");
        read_file(&h, "note").await;
        let original = h.tracker.get(&file);
        *h.snapshots.before_return.lock().unwrap() = Some(Box::new(move || {
            std::fs::rename(&file, file.with_extension("saved")).unwrap();
            std::fs::write(file, "old\n").unwrap();
        }));
        let error = tool.execute(args, &h.ctx).await.unwrap_err();
        assert!(
            matches!(error, ToolError::StaleFile(_)),
            "{} {error}",
            tool.name()
        );
        assert_eq!(h.read_fixture("note"), "old\n");
        assert_eq!(h.read_fixture("note.saved"), "old\n");
        assert_eq!(h.tracker.get(&h.resolve("note")), original);
        assert_eq!(h.snapshots.calls().len(), 1);
    }
}

#[tokio::test]
async fn text_mutations_reject_hard_links_both_before_and_after_review() {
    for after in [false, true] {
        for (tool, args) in text_replacements() {
            let h = Harness::new(AgentMode::Build);
            let outside = tempfile::tempdir().unwrap();
            let external = outside.path().join("external");
            std::fs::write(&external, "old\n").unwrap();
            let file = h.write_fixture("note", "old\n");
            read_file(&h, "note").await;
            let source = external.clone();
            let link = move || {
                std::fs::remove_file(&file).unwrap();
                std::fs::hard_link(source, file).unwrap();
            };
            if after {
                *h.snapshots.before_return.lock().unwrap() = Some(Box::new(link));
            } else {
                link();
            }
            let error = tool.execute(args, &h.ctx).await.unwrap_err();
            assert!(
                error.to_string().contains("single link"),
                "{} {error}",
                tool.name()
            );
            assert_eq!(h.snapshots.calls().len(), usize::from(after));
            assert_eq!(std::fs::read_to_string(&external).unwrap(), "old\n");
            assert_eq!(h.read_fixture("note"), "old\n");
        }
    }
}

#[tokio::test]
async fn text_tools_limit_oversized_originals_before_snapshot() {
    for (tool, args) in text_replacements() {
        let h = Harness::new(AgentMode::Build);
        let path = h.write_fixture("note", "old\n");
        let size = 16 * 1024 * 1024 + 1;
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(size)
            .unwrap();
        let error = tool.execute(args, &h.ctx).await.unwrap_err();
        assert!(
            error.to_string().contains("limit"),
            "{} {error}",
            tool.name()
        );
        assert!(h.snapshots.calls().is_empty());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), size);
        assert!(h.tracker.get(&path).is_none());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn patches_do_not_wait_for_a_fifo_writer_or_replace_a_pipe() {
    use std::os::unix::fs::FileTypeExt;
    let h = Harness::new(AgentMode::Build);
    let pipe = h.resolve("named");
    assert!(std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap()
        .success());
    let patch = "*** Begin Patch\n*** Add File: first\n+new\n*** Delete File: named\n*** End Patch";
    let error = ApplyPatchTool::new()
        .execute(json!({"patch":patch}), &h.ctx)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("regular file"), "{error}");
    assert!(h.snapshots.calls().is_empty());
    assert!(!h.exists("first"));
    assert!(std::fs::symlink_metadata(pipe)
        .unwrap()
        .file_type()
        .is_fifo());
}

#[cfg(unix)]
#[tokio::test]
async fn patch_confirms_source_permissions_again_before_creating_a_move_target() {
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::new(AgentMode::Build);
    let source = h.write_fixture("script", "old\n");
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o755)).unwrap();
    *h.snapshots.before_return.lock().unwrap() = Some(Box::new(move || {
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o600)).unwrap();
    }));
    let patch =
        "diff --git a/script b/other\nsimilarity index 100%\nrename from script\nrename to other\n";
    let error = ApplyPatchTool::new()
        .execute(json!({"patch":patch}), &h.ctx)
        .await
        .unwrap_err();
    assert!(matches!(error, ToolError::StaleFile(_)), "{error}");
    assert_eq!(h.read_fixture("script"), "old\n");
    assert!(!h.exists("other"));
    assert_eq!(
        std::fs::metadata(h.resolve("script"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[tokio::test]
async fn multi_file_patch_protects_a_move_destination_created_during_snapshot() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("script", "old\n");
    h.write_fixture("first", "old\n");
    let other = h.resolve("other");
    *h.snapshots.before_return.lock().unwrap() = Some(Box::new(move || {
        std::fs::write(other, "concurrent").unwrap();
    }));
    let patch="--- a/first\n+++ b/first\n@@ -1 +1 @@\n-old\n+new\ndiff --git a/script b/other\nsimilarity index 100%\nrename from script\nrename to other\n";
    let error = ApplyPatchTool::new()
        .execute(json!({"patch":patch}), &h.ctx)
        .await
        .unwrap_err();
    assert!(matches!(error, ToolError::StaleFile(_)), "{error}");
    assert_eq!(h.read_fixture("script"), "old\n");
    assert_eq!(h.read_fixture("first"), "old\n");
    assert_eq!(h.read_fixture("other"), "concurrent");
    assert!(h.tracker.get(&h.resolve("first")).is_none());
}

#[tokio::test]
async fn edit_bounds_large_replace_all_expansion_before_snapshot_or_output() {
    let h = Harness::new(AgentMode::Build);
    let content = "x".repeat(1024);
    let file = h.write_fixture("note", &content);
    read_file(&h, "note").await;
    let original = h.tracker.get(&file);
    let result = EditTool::new()
        .execute(
            json!({
                "path":"note","old_string":"x","new_string":"y".repeat(16385),"replace_all":true
            }),
            &h.ctx,
        )
        .await
        .unwrap_err();
    assert!(matches!(result, ToolError::InvalidInput(_)) && result.to_string().contains("limit"));
    assert_eq!(h.read_fixture("note"), content);
    assert_eq!(h.tracker.get(&file), original);
    assert!(h.snapshots.calls().is_empty());
}

#[tokio::test]
async fn completed_write_keeps_its_diff_if_cancel_interrupts_diagnostics() {
    struct SlowLsp(CancellationToken);
    #[async_trait]
    impl LspClient for SlowLsp {
        async fn diagnostics(&self, _path: &Path) -> Vec<LspDiagnostic> {
            // The tracked bytes have already been committed. The language
            // server never replies and must not hide them from the caller.
            self.0.cancel();
            std::future::pending().await
        }
    }
    let mut h = Harness::new(AgentMode::Build);
    h.ctx.lsp_client = Some(Arc::new(SlowLsp(h.ctx.cancel.clone())));
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        WriteTool::new().execute(json!({"path": "committed", "content": "saved\n"}), &h.ctx),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(h.ctx.cancel.is_cancelled());
    assert_eq!(h.read_fixture("committed"), "saved\n");
    assert!(result.diff.unwrap().contains("+saved"));
    assert!(h.tracker.get(&h.resolve("committed")).is_some());
    assert_eq!(h.snapshots.calls().len(), 1);
    assert!(diagnostics_events(&h.drain_events()).is_empty());
}

#[tokio::test]
async fn large_preview_never_changes_write_or_sends_partial_patch_text() {
    let h = Harness::new(AgentMode::Build);
    let many = "a\n".repeat(20_001);
    let created = WriteTool::new()
        .execute(json!({"path":"many","content":many}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(h.read_fixture("many"), many);
    assert!(created.diff.is_none() && created.truncated);
    assert_eq!(created.metadata["diff_omitted"], true);
    assert!(created.content.contains("Inline diff omitted"));
    let first = "a".repeat(550_000);
    let second = "b".repeat(550_000);
    let patch=format!("*** Begin Patch\n*** Add File: a.txt\n+{first}\n*** Add File: b.txt\n+{second}\n*** End Patch");
    let changed = ApplyPatchTool::new()
        .execute(json!({"patch":patch}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(h.read_fixture("a.txt"), format!("{first}\n"));
    assert_eq!(h.read_fixture("b.txt"), format!("{second}\n"));
    assert!(changed.diff.is_none() && changed.truncated);
    assert!(changed.content.contains("Inline diff omitted"));
    assert_eq!(changed.metadata["created"].as_array().unwrap().len(), 2);
    assert_eq!(h.snapshots.calls().len(), 2);
    assert!(h.tracker.get(&h.resolve("b.txt")).is_some());
}

#[tokio::test]
async fn large_generated_file_has_small_reviewable_diff_that_round_trips() {
    let h = Harness::new(AgentMode::Build);
    let old = format!(
        "{}old\n{}",
        "same\n".repeat(60_000),
        "rest\n".repeat(60_000)
    );
    let new = old.replace("old\n", "now\n");
    h.write_fixture("generated", &old);
    read_file(&h, "generated").await;
    let result = EditTool::new()
        .execute(
            json!({"path":"generated","old_string":"old\n","new_string":"now\n"}),
            &h.ctx,
        )
        .await
        .unwrap();
    assert!(!result.truncated);
    let diff = result.diff.unwrap();
    assert!(diff.len() < 200 && diff.contains("@@ -59998,7 +59998,7 @@"));
    assert_eq!(h.read_fixture("generated"), new);
    let replay = Harness::new(AgentMode::Build);
    replay.write_fixture("generated", &old);
    ApplyPatchTool::new()
        .execute(json!({"patch":diff}), &replay.ctx)
        .await
        .unwrap();
    assert_eq!(replay.read_fixture("generated"), new);
}

#[tokio::test]
async fn edit_typographic_substrings_preserve_surrounding_unicode_and_endings() {
    let h = Harness::new(AgentMode::Build);
    let source="🚀 “Heading”\r\nπ called ‘Ada’\u{00a0}— Zürich today.\r\n🙂 said ‘Ada’\u{2002}– Zürich yesterday.\n";
    let path = h.write_fixture("notes", source);
    read_file(&h, "notes").await;
    let mut args = json!({"path":"notes","oldString":"'Ada' - Zürich","newString":"“李” → Oslo"});
    let error = EditTool::new()
        .execute(args.clone(), &h.ctx)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("2 matches"));
    assert!(h.snapshots.calls().is_empty());
    assert_eq!(h.read_fixture("notes"), source);
    args["replaceAll"] = json!(true);
    let out = EditTool::new().execute(args, &h.ctx).await.unwrap();
    assert_eq!(out.metadata["replacements"], 2);
    let expected =
        "🚀 “Heading”\r\nπ called “李” → Oslo today.\r\n🙂 said “李” → Oslo yesterday.\n";
    assert_eq!(h.read_fixture("notes"), expected);
    assert_eq!(
        h.tracker.get(&path).unwrap().hash,
        hash_of(expected.as_bytes())
    );
    assert_eq!(h.snapshots.calls().len(), 1);
}

#[tokio::test]
async fn edit_exact_substring_beats_an_earlier_equivalent_dash() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("notes", "count: π−1\ncount: π-1\n");
    read_file(&h, "notes").await;
    let out = EditTool::new()
        .execute(
            json!({"path":"notes","old_string":"π-1","new_string":"π+2","replace_all":true}),
            &h.ctx,
        )
        .await
        .unwrap();
    assert_eq!(out.metadata["replacements"], 1);
    assert_eq!(h.read_fixture("notes"), "count: π−1\ncount: π+2\n");
}

#[tokio::test]
async fn edit_refuses_partial_fuzzy_search_before_even_the_first_change() {
    let h = Harness::new(AgentMode::Build);
    let before = format!(
        "top\nthe original words\nend\ntop\n{}\nend\n",
        "x".repeat(135_000)
    );
    let path = h.write_fixture("notes", &before);
    read_file(&h, "notes").await;
    let error=EditTool::new().execute(json!({
        "path":"notes","old_string":"top\nthe original word\nend","new_string":"replaced","replace_all":true
    }),&h.ctx).await.unwrap_err();
    assert!(
        matches!(error, ToolError::InvalidInput(_)) && error.to_string().contains("shorter exact")
    );
    assert_eq!(h.read_fixture("notes"), before);
    assert_eq!(
        h.tracker.get(&path).unwrap().hash,
        hash_of(before.as_bytes())
    );
    assert!(h.snapshots.calls().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn ordinary_and_paged_read_do_not_wait_for_a_pipe_or_record_a_read() {
    let h = Harness::new(AgentMode::Build);
    let path = h.root().join("pipe");
    assert!(std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap()
        .success());
    for read in [ReadTool::new(), ReadTool::for_agent()] {
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            read.execute(json!({"path":"pipe"}), &h.ctx),
        )
        .await;
        assert!(
            matches!(
                result,
                Ok(Err(ToolError::Io(_) | ToolError::InvalidInput(_)))
            ),
            "{result:?}"
        );
        assert!(h.tracker.get(&path).is_none());
    }
}

#[tokio::test]
async fn read_rechecks_explicit_denial_after_a_suspended_permission_request() {
    #[derive(Default)]
    struct Expiring(AtomicBool);
    #[async_trait]
    impl PermissionRequester for Expiring {
        async fn request(
            &self,
            _request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            self.0.store(true, Ordering::Release);
            Ok(PermissionDecision::Allow)
        }
        fn is_explicitly_denied(&self, action: PermissionAction, _target: &str) -> bool {
            action == PermissionAction::Read && self.0.load(Ordering::Acquire)
        }
    }
    for read in [ReadTool::new(), ReadTool::for_agent()] {
        let mut h = Harness::new(AgentMode::Build);
        let file = h.write_fixture("data", "withheld contents");
        h.ctx.permission_requester = Arc::new(Expiring::default());
        let error = read
            .execute(json!({"path":"data"}), &h.ctx)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ToolError::PermissionDenied {
                action: PermissionAction::Read,
                ..
            }
        ));
        assert!(!error.to_string().contains("withheld contents"));
        assert!(h.tracker.get(&file).is_none());
    }
}

#[tokio::test]
async fn read_directory_ranks_a_bounded_prefix_but_counts_every_visible_entry() {
    let h = Harness::new(AgentMode::Explore);
    let read = ReadTool::for_agent();
    for n in (0..417).rev() {
        h.write_fixture(&format!("items/f{n:03}"), "");
    }
    let mut rows = Vec::new();
    for offset in [1, 200, 399] {
        let output = read
            .execute(
                json!({"path":"items","offset":offset,"limit":1000000}),
                &h.ctx,
            )
            .await
            .unwrap();
        let count = output.metadata["entries_returned"].as_u64().unwrap() as usize;
        assert_eq!(output.metadata["total_entries"], 417);
        assert_eq!(output.metadata["offset"], offset);
        assert_eq!(count, if offset == 399 { 19 } else { 199 });
        assert!(output.content.lines().count() <= 200);
        rows.extend(output.content.lines().take(count).map(str::to_owned));
        assert_eq!(output.truncated, offset != 399);
        if output.truncated {
            assert_eq!(output.metadata["next_offset"], rows.len() + 1);
        }
    }
    assert_eq!(
        rows,
        (0..417).map(|n| format!("f{n:03}")).collect::<Vec<_>>()
    );
    let empty = read
        .execute(json!({"path":"items","offset":i64::MAX}), &h.ctx)
        .await
        .unwrap();
    assert!(!empty.truncated);
    assert_eq!(empty.metadata["total_entries"], 417);
    assert_eq!(empty.metadata["entries_returned"], 0);
}

#[cfg(unix)]
#[tokio::test]
async fn read_directory_skips_special_files_and_keeps_control_names_on_one_row() {
    let h = Harness::new(AgentMode::Build);
    h.write_fixture("items/a\nb", "ok");
    h.write_fixture("items/sub/item", "ok");
    std::os::unix::fs::symlink("sub", h.root().join("items/alias")).unwrap();
    let _listener = std::os::unix::net::UnixListener::bind(h.root().join("items/socket")).unwrap();
    let output = ReadTool::for_agent()
        .execute(json!({"path":"items"}), &h.ctx)
        .await
        .unwrap();
    assert_eq!(output.content, "a�b\nsub/\n");
    assert_eq!(output.metadata["total_entries"], 2);
}

#[tokio::test]
async fn native_pdf_read_delivers_a_scan_on_the_guarded_handle_without_persisting_its_bytes() {
    let bytes = PdfFixture::new()
        .raw_page(b"0 0 1 RG 72 72 200 100 re S")
        .build();
    let read = ReadTool::for_agent();
    for mode in [AgentMode::Build, AgentMode::Plan, AgentMode::Explore] {
        let h = Harness::new(mode);
        let file = h.write_fixture("scan.pdf", &bytes);
        let out = read
            .execute(json!({"path":"scan.pdf","native_pdf":true}), &h.ctx)
            .await
            .unwrap();
        assert_eq!(out.documents.len(), 1);
        let file_input = &out.documents[0];
        assert_eq!(file_input.media_type, "application/pdf");
        assert!(file_input.name.is_none());
        assert_eq!(
            opencode_core::decode_base64(&file_input.data).unwrap(),
            bytes
        );
        assert_eq!(out.metadata["pages"], 1);
        assert!(out.content.contains("1 page"));
        assert!(!out.content.contains("scan.pdf"));
        assert!(!serde_json::to_string(&out).unwrap().contains("JVBERi0"));
        assert_eq!(
            h.permissions.requests(),
            [(PermissionAction::Read, normalize_path(&file))]
        );
        let preview = h.permissions.previews.lock().unwrap()[0].clone().unwrap();
        assert!(preview.contains("entire PDF") && preview.contains("metadata"));
        assert!(h.tracker.get(&file).is_none());
        assert!(h.snapshots.calls().is_empty());
        assert!(expect_invalid_input(
            read.execute(json!({"path":"scan.pdf"}), &h.ctx)
                .await
                .unwrap_err()
        )
        .contains("No extractable text"));
    }
}

#[tokio::test]
async fn native_pdf_read_never_upgrades_a_page_request_or_bypasses_permission_and_containment() {
    let h = Harness::new(AgentMode::Build);
    let read = ReadTool::for_agent();
    let bytes = PdfFixture::new().text_page(&["keep this private"]).build();
    h.write_fixture("protected.pdf", &bytes);
    for property in ["pages", "page_char", "offset", "limit", "column", "query"] {
        let mut args = json!({"path":"protected.pdf","native_pdf":true});
        args[property] = if property == "pages" {
            json!("1")
        } else {
            json!(1)
        };
        assert!(read.execute(args, &h.ctx).await.is_err(), "{property}");
    }
    let outside = tempfile::tempdir().unwrap();
    let external = outside.path().join("outside.pdf");
    std::fs::write(&external, &bytes).unwrap();
    assert!(read
        .execute(json!({"path":external,"native_pdf":true}), &h.ctx)
        .await
        .is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&external, h.root().join("linked.pdf")).unwrap();
        assert!(read
            .execute(json!({"path":"linked.pdf","native_pdf":true}), &h.ctx)
            .await
            .is_err());
    }
    assert!(h.permissions.requests().is_empty());
    h.permissions.deny_target_containing("protected.pdf");
    let denied = read
        .execute(json!({"path":"protected.pdf","native_pdf":true}), &h.ctx)
        .await
        .unwrap_err();
    assert!(matches!(
        denied,
        ToolError::PermissionDenied {
            action: PermissionAction::Read,
            ..
        }
    ));
    h.write_fixture("other.pdf", &bytes);
    h.ctx.cancel.cancel();
    assert!(matches!(
        read.execute(json!({"path":"other.pdf","native_pdf":true}), &h.ctx)
            .await,
        Err(ToolError::Cancelled)
    ));
}

#[tokio::test]
async fn native_pdf_read_checks_size_page_count_and_content_without_a_binary_fallback() {
    use opencode_core::document::MAX_TOOL_DOCUMENT_BYTES;
    let h = Harness::new(AgentMode::Build);
    let read = ReadTool::for_agent();
    let mut many = PdfFixture::new();
    for _ in 0..201 {
        many = many.raw_page(b"0 0 1 RG 72 72 200 100 re S");
    }
    let ordinary = PdfFixture::new().text_page(&["hello"]);
    let args = json!({"path":"read.pdf","native_pdf":true});
    for invalid in [
        opencode_core::decode_base64(PDF_ENCRYPTED_USER_B64).unwrap(),
        opencode_core::decode_base64(PDF_ENCRYPTED_OWNER_B64).unwrap(),
        PdfFixture::new().build(),
        many.build(),
        b"%PDF-1.7\nmalformed\n%%EOF".to_vec(),
        b"plain".to_vec(),
        b"\x89PNG\r\n\x1a\n".to_vec(),
        pdf_at_exact_size(&ordinary, MAX_TOOL_DOCUMENT_BYTES + 1),
    ] {
        h.write_fixture("read.pdf", &invalid);
        let err = read.execute(args.clone(), &h.ctx).await.unwrap_err();
        assert!(matches!(err, ToolError::InvalidInput(_)), "{err}");
        assert!(!err.to_string().contains("JVBERi0"));
    }
    let exact = pdf_at_exact_size(&ordinary, MAX_TOOL_DOCUMENT_BYTES);
    h.write_fixture("read.pdf", &exact);
    let out = read.execute(args, &h.ctx).await.unwrap();
    assert_eq!(
        opencode_core::decode_base64(&out.documents[0].data).unwrap(),
        exact
    );
}

#[tokio::test]
async fn read_columns_reassemble_redacted_unicode_and_verify_the_entire_file() {
    use opencode_core::agent::MAX_TOOL_OUTPUT_BYTES;
    use opencode_tools::env_secrets::StaticEnvSecrets;
    let h = Harness::new(AgentMode::Build);
    let secrets = StaticEnvSecrets::from_pairs([("SAMPLE", "REPLACE_WHOLE_VALUE")]);
    // Cross the initial 1 KiB sniff, a 64 KiB read and a user-visible page.
    let mut line = String::new();
    for size in [1021, MAX_TOOL_OUTPUT_BYTES / 2 - 5, 65536 + 1017] {
        line.push_str(&"a".repeat(size - line.len()));
        line.push_str("REPLACE_WHOLE_VALUE");
    }
    line.push_str(&"e\u{301}🚀é中".repeat(25000));
    let source = format!("a\n{line}\r\nafterwards\r\n");
    let path = h.write_fixture("generated.json", &source);
    let mut joined = String::new();
    let mut column = 1usize;
    loop {
        let page = ReadTool::execute_for_agent(
            json!({"path":"generated.json","offset":2,"column":column}),
            &h.ctx,
            &secrets,
        )
        .await
        .unwrap();
        assert!(page.content.len() <= MAX_TOOL_OUTPUT_BYTES);
        assert!(!page.content.contains("REPLACE") && !page.content.contains("_VALUE"));
        assert_eq!(page.metadata["column"], column);
        assert_eq!(page.metadata["offset"], 2);
        assert_eq!(page.metadata["total_lines"], 3);
        let text = page
            .content
            .lines()
            .next()
            .unwrap()
            .strip_prefix("2: ")
            .unwrap();
        assert!(!text.is_empty() && !text.contains('\r'));
        joined.push_str(text);
        assert_eq!(page.metadata["columns_returned"], text.chars().count());
        if !page.truncated {
            assert!(page.metadata.get("next_column").is_none());
            assert!(page.content.contains("End of line 2"));
            break;
        }
        column += text.chars().count();
        assert_eq!(page.metadata["next_column"], column);
        assert!(page
            .content
            .contains(&format!("Continue with offset=2 column={column}")));
        assert!(column <= line.len());
    }
    assert_eq!(joined, line.replace("REPLACE_WHOLE_VALUE", "***"));
    assert_eq!(
        h.tracker.get(&path).unwrap().hash,
        hash_of(source.as_bytes())
    );
    h.write_fixture("generated.json", format!("{source}changed"));
    assert!(matches!(
        EditTool::new()
            .execute(
                json!({"path":"generated.json","old_string":"afterwards","new_string":"later"}),
                &h.ctx
            )
            .await,
        Err(ToolError::StaleFile(_))
    ));
}

#[tokio::test]
async fn read_columns_support_tail_empty_lines_and_crlf_across_chunks() {
    use opencode_tools::env_secrets::StaticEnvSecrets;
    let h = Harness::new(AgentMode::Plan);
    let secrets = StaticEnvSecrets::from_pairs([("SECRET", "REPLACEME")]);
    let line = " ".repeat(1023);
    h.write_fixture(
        "notes",
        format!("{line}\r\n\n🚀abcdefREPLACEME end\r\nlast\r"),
    );
    let read = |offset: i64, column: usize| {
        ReadTool::execute_for_agent(
            json!({"path":"notes","offset":offset,"column":column,"limit":1}),
            &h.ctx,
            &secrets,
        )
    };
    assert!(read(1, 1023).await.unwrap().content.starts_with("1:  \n"));
    assert!(read(2, 1).await.unwrap().content.starts_with("2: \n"));
    assert!(read(-2, 2)
        .await
        .unwrap()
        .content
        .starts_with("3: abcdef*** end\n"));
    assert!(read(-2, 11).await.unwrap().content.starts_with("3:  end\n"));
    assert!(read(-1, 1)
        .await
        .unwrap()
        .content
        .starts_with("4: last\r\n"));
    for (line, column) in [(1, 1024), (2, 2), (3, usize::MAX), (5, 1), (0, 1), (1, 0)] {
        assert!(
            matches!(read(line, column).await, Err(ToolError::InvalidInput(_))),
            "{line}:{column}"
        );
    }
}

#[tokio::test]
async fn read_columns_require_guarded_text_and_fail_before_tracking_unusable_results() {
    use opencode_tools::env_secrets::{FailingEnvSecrets, StaticEnvSecrets};
    let h = Harness::new(AgentMode::Explore);
    let secrets = StaticEnvSecrets::from_pairs([("TEST", "PRIVATE_VALUE")]);
    let plain = h.write_fixture("sample", "body");
    let read = |args| ReadTool::execute_for_agent(args, &h.ctx, &secrets);
    for args in [
        json!({"path":"sample","column":1}),
        json!({"path":"sample","column":0,"offset":1}),
        json!({"path":"sample","column":1,"offset":1,"limit":2}),
        json!({"path":"sample","column":1,"offset":1,"pages":"1"}),
        json!({"path":"sample","column":1,"offset":1,"native_pdf":true}),
        json!({"path":"sample","column":1,"offset":1,"native_pdf":false}),
        json!({"path":"sample","column":1,"offset":1,"page_char":2}),
        json!({"path":"sample","column":"1","offset":1}),
        json!({"path":"sample","column":1,"offset":0}),
        json!({"path":".","column":1,"offset":1}),
    ] {
        assert!(read(args).await.is_err());
    }
    let direct = json!({"path":"sample","column":1,"offset":1});
    assert!(ReadTool::for_agent()
        .execute(direct.clone(), &h.ctx)
        .await
        .is_err());
    let broken = FailingEnvSecrets::new("private fixture");
    let error = ReadTool::execute_for_agent(direct.clone(), &h.ctx, &broken)
        .await
        .unwrap_err();
    assert!(!error.to_string().contains("private fixture"));
    for (name, body) in [
        ("bad-file", b"read\n\xff".as_slice()),
        ("binary", b"read\n\0hidden"),
        ("pdf", b"%PDF-1.4\n"),
        ("image", b"\x89PNG\r\n\x1a\n"),
    ] {
        let path = h.write_fixture(name, body);
        assert!(read(json!({"path":name,"offset":1,"column":1}))
            .await
            .is_err());
        assert!(h.tracker.get(&path).is_none());
    }
    let outside = tempfile::tempdir().unwrap();
    let other = outside.path().join("notes");
    std::fs::write(&other, "private").unwrap();
    assert!(read(json!({"path":other,"offset":1,"column":1}))
        .await
        .is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&other, h.resolve("linked")).unwrap();
        assert!(read(json!({"path":"linked","offset":1,"column":1}))
            .await
            .is_err());
    }
    h.permissions.deny_target_containing("sample");
    assert!(matches!(
        read(direct).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    let cancel = h.write_fixture("cancel", "no results");
    h.ctx.cancel.cancel();
    assert!(matches!(
        read(json!({"path":"cancel","offset":1,"column":1})).await,
        Err(ToolError::Cancelled)
    ));
    assert!(h.tracker.get(&plain).is_none());
    assert!(h.tracker.get(&cancel).is_none());
}
