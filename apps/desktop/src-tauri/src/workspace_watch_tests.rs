//! T105 desktop integration tests: the real `notify` workspace watcher wired
//! through `AppRuntime` (start → emit → workspace switch → session switch →
//! non-fatal failure/recovery → shutdown) plus the `workspace_watch_status`
//! mock-Tauri IPC wire.
//!
//! These use real temp workspaces and real filesystem writes, so they are
//! timing-based: every wait is a generous poll (up to 8 s) that returns as soon
//! as the debounced event arrives (150 ms quiet window). No network, no API
//! keys, no external processes.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tauri::test::mock_builder;
use tauri::Manager;
use tauri::WebviewWindowBuilder;

use crate::bridge::test_support::RecordingSink;
use crate::bridge::EventSink;
use crate::tests::{invoke_ipc, mock_context_with_updater_plugin, MockProvider, WorkspaceFixture};
use crate::workspace_watch::{
    workspace_watch_key, WorkspaceFilesChangedEvent, WorkspaceFilesEventSink, IGNORED_DIR_NAMES,
    MAX_CHANGED_PATHS, WATCH_DEBOUNCE_MS, WATCH_MAX_BATCH_MS, WORKSPACE_FILES_CHANGED_EVENT,
};
use crate::AppRuntime;

const WAIT: Duration = Duration::from_secs(8);

#[derive(Default)]
struct RecordingWatchSink {
    events: Mutex<Vec<WorkspaceFilesChangedEvent>>,
}

impl RecordingWatchSink {
    fn events(&self) -> Vec<WorkspaceFilesChangedEvent> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn len(&self) -> usize {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    async fn wait_for(
        &self,
        what: &str,
        predicate: impl Fn(&WorkspaceFilesChangedEvent) -> bool,
        timeout: Duration,
    ) -> WorkspaceFilesChangedEvent {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(found) = self.events().into_iter().find(|event| predicate(event)) {
                return found;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for workspace-files-changed ({what}); saw {:?}",
                self.events()
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }
}

impl WorkspaceFilesEventSink for RecordingWatchSink {
    fn files_changed(&self, event: &WorkspaceFilesChangedEvent) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event.clone());
    }
}

fn key_for(path: &Path) -> String {
    workspace_watch_key(path).expect("canonical workspace key")
}

fn write(root: &Path, name: &str, content: &str) {
    let target = root.join(name);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).expect("create parent dir");
    }
    std::fs::write(target, content).expect("write workspace file");
}

async fn start_watched(
    fixture: &WorkspaceFixture,
    watch_sink: Arc<RecordingWatchSink>,
) -> Arc<AppRuntime> {
    let options = fixture
        .options()
        .with_workspace_watch_sink(watch_sink as Arc<dyn WorkspaceFilesEventSink>);
    let event_sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    AppRuntime::start(options, event_sink).await
}

/// Give FSEvents a beat to install its stream before the first write so the
/// test never races watcher startup.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(350)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_watcher_emits_for_the_active_workspace_and_stops_on_shutdown() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let sink = Arc::new(RecordingWatchSink::default());
    let app = start_watched(&fixture, Arc::clone(&sink)).await;
    let key = key_for(fixture.workspace_root());

    // The startup runtime starts watching its canonical workspace.
    let status = app.workspace_watch_status();
    assert!(status.active, "watcher must be active after startup");
    assert_eq!(status.workspace.as_deref(), Some(key.as_str()));
    assert_eq!(status.error, None);
    assert_eq!(status.debounce_ms, WATCH_DEBOUNCE_MS);
    assert_eq!(status.max_batch_ms, WATCH_MAX_BATCH_MS);
    assert_eq!(status.max_paths, MAX_CHANGED_PATHS);
    assert_eq!(
        status.ignored_dirs,
        IGNORED_DIR_NAMES
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>()
    );

    settle().await;
    write(fixture.workspace_root(), "watched.txt", "hello\n");
    let event = sink
        .wait_for(
            "watched.txt",
            |event| event.paths.iter().any(|entry| entry.path == "watched.txt"),
            WAIT,
        )
        .await;
    assert_eq!(event.workspace, key);
    assert_eq!(event.seq, 1, "the first debounced batch is seq 1");
    assert_eq!(event.count, event.paths.len());
    assert!(!event.truncated);
    let entry = event
        .paths
        .iter()
        .find(|entry| entry.path == "watched.txt")
        .expect("watched.txt change");
    assert!(
        matches!(
            entry.kind,
            crate::workspace_watch::WorkspaceChangeKind::Created
                | crate::workspace_watch::WorkspaceChangeKind::Changed
        ),
        "unexpected create kind: {:?}",
        entry.kind
    );
    assert!(entry.from.is_none());
    // Every emitted path is workspace-relative and inside the workspace.
    assert!(event.paths.iter().all(|entry| {
        !entry.path.starts_with('/') && !entry.path.contains("..") && !entry.path.is_empty()
    }));

    // Ignored dirs stay silent while the watcher is live.
    let baseline = sink.len();
    write(fixture.workspace_root(), "node_modules/pkg/index.js", "x");
    write(fixture.workspace_root(), ".git/index", "x");
    write(fixture.workspace_root(), "target/debug/app", "x");
    tokio::time::sleep(Duration::from_millis(650)).await;
    assert_eq!(
        sink.len(),
        baseline,
        "ignored directories must not emit events: {:?}",
        sink.events()
    );

    // Shutdown stops the watcher and joins its thread; later writes are silent.
    app.shutdown().await;
    let status = app.workspace_watch_status();
    assert!(!status.active, "shutdown must stop the watcher");
    assert_eq!(status.workspace, None);
    let after_shutdown = sink.len();
    write(fixture.workspace_root(), "after-shutdown.txt", "x");
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(
        sink.len(),
        after_shutdown,
        "no watcher event may arrive after shutdown: {:?}",
        sink.events()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opening_another_workspace_repoints_the_watcher_and_old_writes_stop() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let workspace_b = fixture.add_workspace("watcher-workspace-b");
    let key_a = key_for(fixture.workspace_root());
    let key_b = key_for(&workspace_b);
    let sink = Arc::new(RecordingWatchSink::default());
    let app = start_watched(&fixture, Arc::clone(&sink)).await;
    settle().await;

    write(fixture.workspace_root(), "a.txt", "a");
    sink.wait_for(
        "a.txt before switch",
        |event| event.workspace == key_a && event.paths.iter().any(|entry| entry.path == "a.txt"),
        WAIT,
    )
    .await;

    // `open_workspace` installs the new display runtime via adopt_display_runtime,
    // which repoints the watcher synchronously before the command resolves.
    let snapshot = app
        .open_workspace(workspace_b.to_str().expect("workspace B path"))
        .await
        .expect("open workspace B");
    assert_eq!(snapshot.workspace_path, key_b);
    let status = app.workspace_watch_status();
    assert!(status.active, "watcher must stay active after the switch");
    assert_eq!(status.workspace.as_deref(), Some(key_b.as_str()));
    assert_eq!(status.error, None);
    let baseline = sink.len();

    settle().await;
    write(&workspace_b, "b.txt", "b");
    let event_b = sink
        .wait_for(
            "b.txt in workspace B",
            |event| {
                event.workspace == key_b && event.paths.iter().any(|entry| entry.path == "b.txt")
            },
            WAIT,
        )
        .await;
    assert_eq!(event_b.workspace, key_b);

    // Writes to the old workspace must not surface any more.
    write(fixture.workspace_root(), "a-late.txt", "a");
    write(&workspace_b, "node_modules/noisy.js", "noise");
    tokio::time::sleep(Duration::from_millis(700)).await;
    let after = &sink.events()[baseline..];
    assert!(
        after.iter().all(|event| event.workspace == key_b),
        "only the new workspace may emit after the switch: {after:?}"
    );
    assert!(
        after
            .iter()
            .all(|event| event.paths.iter().all(|entry| entry.path != "a-late.txt")),
        "old-workspace writes must stay silent: {after:?}"
    );
    assert!(
        after.iter().all(|event| event
            .paths
            .iter()
            .all(|entry| !entry.path.contains("node_modules"))),
        "ignored dirs in the new workspace stay silent: {after:?}"
    );
    app.shutdown().await;
    assert!(!app.workspace_watch_status().active);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opening_a_session_in_another_workspace_repoints_the_watcher() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let workspace_a = fixture.workspace_root().to_path_buf();
    let workspace_b = fixture.add_workspace("watcher-session-workspace-b");
    let key_a = key_for(&workspace_a);
    let key_b = key_for(&workspace_b);
    let sink = Arc::new(RecordingWatchSink::default());
    let app = start_watched(&fixture, Arc::clone(&sink)).await;

    // Create a session in B, then come back to A so B's session is a
    // cross-workspace target for `open_session_anywhere`.
    app.open_workspace(workspace_b.to_str().expect("workspace B path"))
        .await
        .expect("open workspace B");
    let created = app.new_session().await.expect("new session in B");
    let session_id = created.session.id.to_string();
    app.open_workspace(workspace_a.to_str().expect("workspace A path"))
        .await
        .expect("open workspace A");
    assert_eq!(
        app.workspace_watch_status().workspace.as_deref(),
        Some(key_a.as_str())
    );

    // Displaying B's session rebuilds the display runtime for B through
    // `adopt_display_runtime`, which moves the watcher to B.
    let snapshot = app
        .open_session_anywhere(&session_id)
        .await
        .expect("open cross-workspace session");
    assert_eq!(snapshot.workspace_path, key_b);
    let status = app.workspace_watch_status();
    assert!(status.active);
    assert_eq!(status.workspace.as_deref(), Some(key_b.as_str()));
    assert_eq!(status.error, None);
    let baseline = sink.len();

    settle().await;
    write(&workspace_b, "from-session-workspace.txt", "b");
    let event_b = sink
        .wait_for(
            "session workspace B event",
            |event| {
                event.workspace == key_b
                    && event
                        .paths
                        .iter()
                        .any(|entry| entry.path == "from-session-workspace.txt")
            },
            WAIT,
        )
        .await;
    assert_eq!(event_b.workspace, key_b);

    write(&workspace_a, "from-old-workspace.txt", "a");
    tokio::time::sleep(Duration::from_millis(700)).await;
    let after = &sink.events()[baseline..];
    assert!(
        after.iter().all(|event| event.workspace == key_b),
        "only the session's workspace may emit: {after:?}"
    );
    assert!(
        after.iter().all(|event| event
            .paths
            .iter()
            .all(|entry| entry.path != "from-old-workspace.txt")),
        "the previously displayed workspace must be silent: {after:?}"
    );
    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watcher_start_failure_is_nonfatal_logged_and_recovers() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let sink = Arc::new(RecordingWatchSink::default());
    let app = start_watched(&fixture, Arc::clone(&sink)).await;
    assert!(app.workspace_watch_status().active);

    // Point the watcher at a directory that does not exist: non-fatal, recorded.
    let missing = std::env::temp_dir().join(format!(
        "truongcode-t105-missing-workspace-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    app.sync_workspace_watch(&missing);
    let status = app.workspace_watch_status();
    assert!(
        !status.active,
        "no watcher should be active for a missing root"
    );
    assert_eq!(status.workspace, None);
    let error = status
        .error
        .as_deref()
        .expect("the start failure is recorded for workspace_watch_status");
    assert!(
        error.contains("cannot watch workspace"),
        "unexpected watcher error: {error}"
    );

    // The runtime keeps serving: bootstrap and session listing are unaffected.
    let snapshot = app.bootstrap().await.expect("bootstrap still works");
    assert_eq!(snapshot.workspace_path, key_for(fixture.workspace_root()));
    assert!(app.list_sessions().await.is_ok());
    let baseline = sink.len();

    // Re-pointing at the real workspace recovers the watcher.
    app.sync_workspace_watch(fixture.workspace_root());
    let status = app.workspace_watch_status();
    assert!(status.active, "watcher recovers for a valid root");
    assert_eq!(
        status.workspace.as_deref(),
        Some(key_for(fixture.workspace_root()).as_str())
    );
    assert_eq!(status.error, None);
    settle().await;
    write(fixture.workspace_root(), "recovered.txt", "ok");
    let event = sink
        .wait_for(
            "recovered.txt",
            |event| {
                event
                    .paths
                    .iter()
                    .any(|entry| entry.path == "recovered.txt")
            },
            WAIT,
        )
        .await;
    assert_eq!(event.workspace, key_for(fixture.workspace_root()));
    assert_eq!(event.seq, 1, "a fresh watcher starts at seq 1");
    assert!(sink.len() > baseline);
    app.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_watch_status_ipc_is_registered_and_typed() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let key = key_for(fixture.workspace_root());
    let watch_sink = Arc::new(RecordingWatchSink::default());
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = AppRuntime::start(
        fixture
            .options()
            .with_workspace_watch_sink(watch_sink as Arc<dyn WorkspaceFilesEventSink>),
        sink,
    )
    .await;
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    let status: Value = invoke_ipc(&webview, "workspace_watch_status", json!({}))
        .expect("workspace_watch_status IPC must be registered");
    assert_eq!(status["active"], true);
    assert_eq!(status["workspace"], key);
    assert_eq!(status["error"], Value::Null);
    assert_eq!(status["debounce_ms"], WATCH_DEBOUNCE_MS);
    assert_eq!(status["max_batch_ms"], WATCH_MAX_BATCH_MS);
    assert_eq!(status["max_paths"], MAX_CHANGED_PATHS);
    let ignored = status["ignored_dirs"]
        .as_array()
        .expect("ignored_dirs array");
    for expected in [".git", "node_modules", "target", "dist", "build", "vendor"] {
        assert!(
            ignored.iter().any(|value| value == expected),
            "ignored_dirs should list {expected}: {ignored:?}"
        );
    }
    assert!(
        !ignored.iter().any(|value| value == ".opencode"),
        ".opencode must stay watched"
    );

    runtime.shutdown().await;
    let after: Value = invoke_ipc(&webview, "workspace_watch_status", json!({}))
        .expect("workspace_watch_status IPC after shutdown");
    assert_eq!(after["active"], false);
    assert_eq!(after["workspace"], Value::Null);
    assert_eq!(after["error"], Value::Null);
}

/// The event name is the wire contract the frontend listens on.
#[test]
fn workspace_files_changed_event_name_is_stable() {
    assert_eq!(WORKSPACE_FILES_CHANGED_EVENT, "workspace-files-changed");
    assert_eq!(
        crate::WORKSPACE_FILES_CHANGED_EVENT,
        "workspace-files-changed"
    );
}
