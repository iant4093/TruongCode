//! T105: real filesystem watcher for the **active/displayed** workspace.
//!
//! The T83 FileViewer refresh and the T32 workspace tree used to rely on a
//! 1.8 s stat poll and manual refresh only. This module adds a real native
//! recursive watcher (the pinned `notify` crate, FSEvents on macOS / inotify on
//! Linux / ReadDirectoryChangesW on Windows) for the workspace the user is
//! currently looking at:
//!
//! * [`WorkspaceWatcher::start`] canonicalizes the workspace root, installs a
//!   recursive [`RecommendedWatcher`] with access/metadata events masked out,
//!   and spawns one worker thread named `truongcode-workspace-watch`.
//! * The backend callback feeds a bounded, deduplicated batch and only
//!   wakes the worker when a new burst starts. Slow WebView delivery never
//!   retains a queue of raw events or blocks the filesystem callback.
//! * Raw events are mapped to workspace-relative paths and coarse kinds
//!   (`created` / `changed` / `removed` / `renamed` / `any`). Noisy directories
//!   ([`IGNORED_DIR_NAMES`]) and OS noise files ([`IGNORED_FILE_NAMES`]) are
//!   dropped before they reach a batch. `.opencode` is deliberately **not**
//!   ignored (custom commands/agents/skills live there); `.git`, `node_modules`,
//!   `target`, `dist`, `build`, `vendor`, caches, … are. Only paths inside the
//!   canonical workspace root are ever reported — the payload cannot leak an
//!   outside path.
//! * Bursts are debounced/coalesced per workspace: one batch is emitted after
//!   [`WATCH_DEBOUNCE_MS`] of quiet (or at most [`WATCH_MAX_BATCH_MS`] after the
//!   first event of the burst), de-duplicated by path (the last kind observed in
//!   the batch wins, sorted by path), capped at [`MAX_CHANGED_PATHS`] paths with
//!   `count` + `truncated` so the frontend can fall back to a full reconcile.
//! * Each batch increments a per-watcher monotonic `seq` and is delivered once
//!   through a [`WorkspaceFilesEventSink`]. Production wires
//!   [`TauriWorkspaceFilesSink`], which emits **one** custom Tauri event,
//!   [`WORKSPACE_FILES_CHANGED_EVENT`] (`workspace-files-changed`), to the
//!   `main` webview only (never the in-app browser child page). Tests inject an
//!   in-memory recorder.
//! * Stopping (workspace switch / shutdown / drop) drops the backend first
//!   (which stops its runloop thread and releases the event sender), then joins
//!   the worker so no thread or watcher outlives the handle. No event is
//!   emitted after `stop` returns.
//! * A failed start is a typed `Err(String)` — never a panic. `AppRuntime`
//!   records the error for `workspace_watch_status`, logs it and keeps serving;
//!   the existing T83 stat poll + T32 manual/refresh-on-open remain the
//!   fallback.
//!
//! Scope: the active/displayed workspace only (the one the Files tab, Quick
//! Open and the FileViewer read). The TUI has no watcher. Agent writes through
//! the normal tools are filesystem writes too, so they trigger the same event;
//! there is no self-write suppression. Settings/config files outside the
//! workspace (global config, auth, state dir, snapshots) are not watched.
//!
//! macOS FSEvents is imprecise: one write may surface as create + modify for
//! the same path, and a rename may be reported as unpaired `Modify(Name)`
//! events for both the old and new path. The batch de-duplicates by path and
//! the frontend confirms the open file with the existing path-guarded
//! `workspace_file_stat` probe before deciding `changed` vs `removed`, so the
//! coarse kinds are hints rather than a precise event journal. The 1.8 s stat
//! poll stays as the reconciliation fallback.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use notify::event::ModifyKind;
use notify::{Config, Event, EventKind, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};
use opencode_tui::runtime::canonicalize_workspace;
use serde::{Deserialize, Serialize};

/// Tauri event carrying one debounced batch of workspace filesystem changes.
pub const WORKSPACE_FILES_CHANGED_EVENT: &str = "workspace-files-changed";

/// Quiet window: a batch is emitted once no raw event arrived for this long.
pub const WATCH_DEBOUNCE_MS: u64 = 150;
/// Upper bound on how long a continuous burst may postpone a batch.
pub const WATCH_MAX_BATCH_MS: u64 = 600;
/// Maximum number of changes carried by one `workspace-files-changed` payload.
pub const MAX_CHANGED_PATHS: usize = 200;
/// Hard bound on the number of distinct paths tracked in one pending batch.
/// Beyond this the batch is marked truncated and stops growing (the frontend
/// falls back to a full reconcile for truncated batches).
pub const MAX_PENDING_PATHS: usize = 2_000;

/// Directory names ignored at any depth of the workspace tree.
///
/// `.opencode` is intentionally **not** listed: users edit custom
/// commands/agents/skills there and expect the tree/viewer to refresh.
/// `.truongcode` is the local app-state convention and stays out of events.
pub const IGNORED_DIR_NAMES: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".turbo",
    ".cache",
    ".truongcode",
    "vendor",
    "__pycache__",
    ".venv",
];

/// Basenames of OS/editor noise files that are ignored.
pub const IGNORED_FILE_NAMES: &[&str] = &[".DS_Store", "Thumbs.db"];

/// Root-relative wildcard used for a rescan notice (`notify` `Flag::Rescan` or
/// an unlocated `EventKind::Any`): the frontend treats `.` as "anything in the
/// workspace may have changed".
pub const WILDCARD_PATH: &str = ".";

/// Coarse kind of a workspace change. FSEvents is not a precise journal; see
/// the module docs. `renamed` may be unpaired (one path, no `from`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceChangeKind {
    Created,
    Changed,
    Removed,
    Renamed,
    Any,
}

/// One changed path in a [`WorkspaceFilesChangedEvent`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileChange {
    /// Workspace-relative path with `/` separators (or `.` for a rescan).
    pub path: String,
    /// Previous workspace-relative path when the backend paired a rename's old
    /// and new sides (inotify/ReadDirectoryChangesW); absent for an unpaired
    /// FSEvents rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub kind: WorkspaceChangeKind,
}

/// Payload of the `workspace-files-changed` Tauri event (T105).
///
/// `count` is the number of distinct tracked paths in the batch (bounded by
/// [`MAX_PENDING_PATHS`]); `paths` carries at most [`MAX_CHANGED_PATHS`] of
/// them in sorted order; `truncated` is true when something was left out.
/// `seq` is a per-watcher strictly increasing batch number starting at 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFilesChangedEvent {
    /// Normalized canonical workspace root (`/` separators) — matches the
    /// frontend's `workspacePath`.
    pub workspace: String,
    pub paths: Vec<WorkspaceFileChange>,
    pub count: usize,
    pub truncated: bool,
    pub seq: u64,
}

/// Destination for `workspace-files-changed` events. Production wires
/// [`TauriWorkspaceFilesSink`]; tests record events in memory. No sink means
/// no watcher is started (embedders/tests opt in explicitly).
pub trait WorkspaceFilesEventSink: Send + Sync {
    fn files_changed(&self, event: &WorkspaceFilesChangedEvent);
}

/// Emits `workspace-files-changed` only to the `main` webview: `AppHandle::emit`
/// would broadcast to the in-app browser child page as well.
pub struct TauriWorkspaceFilesSink<R: tauri::Runtime = tauri::Wry> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> TauriWorkspaceFilesSink<R> {
    pub fn new(app: tauri::AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: tauri::Runtime> WorkspaceFilesEventSink for TauriWorkspaceFilesSink<R> {
    fn files_changed(&self, event: &WorkspaceFilesChangedEvent) {
        use tauri::Emitter;
        if let Err(error) = self.app.emit_to(
            tauri::EventTarget::webview("main"),
            WORKSPACE_FILES_CHANGED_EVENT,
            event,
        ) {
            tracing::warn!(
                %error,
                "failed to emit workspace-files-changed to the desktop frontend"
            );
        }
    }
}

/// Fallback sink used when an [`AppRuntime`](crate::AppRuntime) runs without a
/// Tauri app handle: changes are debug-logged only.
pub struct NullWorkspaceFilesSink;

impl WorkspaceFilesEventSink for NullWorkspaceFilesSink {
    fn files_changed(&self, event: &WorkspaceFilesChangedEvent) {
        tracing::debug!(
            workspace = %event.workspace,
            count = event.count,
            seq = event.seq,
            "workspace files changed (no event sink attached)"
        );
    }
}

/// Snapshot of the active watcher for `workspace_watch_status` (QA/debug).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceWatchStatus {
    /// True while a watcher is running for the displayed workspace.
    pub active: bool,
    /// Normalized canonical root currently watched, if any.
    pub workspace: Option<String>,
    /// Last watcher start failure, if any. A failure is non-fatal; the T83
    /// stat poll and manual refresh keep working.
    pub error: Option<String>,
    /// Directory names filtered out of events.
    pub ignored_dirs: Vec<String>,
    /// Quiet debounce window in milliseconds.
    pub debounce_ms: u64,
    /// Maximum batch latency in milliseconds.
    pub max_batch_ms: u64,
    /// Maximum paths carried by one event.
    pub max_paths: usize,
}

/// Normalized (`/`-separated) canonical workspace root used as the event's
/// `workspace` value. `None` when the directory cannot be canonicalized.
pub fn workspace_watch_key(workspace_root: &Path) -> Option<String> {
    let root = canonicalize_workspace(workspace_root).ok()?;
    Some(opencode_core::normalize_path(&root))
}

/// Map one backend event to filtered, workspace-relative changes. Pure; the
/// unit tests feed hand-built `notify::Event`s (the real backend is exercised
/// by the temp-dir tests below).
pub fn changes_for_event(workspace_root: &Path, event: &Event) -> Vec<WorkspaceFileChange> {
    let mut changes = Vec::new();
    visit_changes(workspace_root, event, |change| changes.push(change));
    changes
}

// Stream the backend's paths. A rescan notice always wins over filtering
// and paired renames must retain both endpoints until after classification.
fn visit_changes(root: &Path, event: &Event, mut accept: impl FnMut(WorkspaceFileChange)) {
    if event.need_rescan() {
        accept(wildcard_change());
        return;
    }
    let kind = match &event.kind {
        EventKind::Access(_) => return,
        EventKind::Create(_) => WorkspaceChangeKind::Created,
        EventKind::Remove(_) => WorkspaceChangeKind::Removed,
        EventKind::Modify(ModifyKind::Name(_)) => {
            if let Some(change) = rename_change(root, &event.paths) {
                accept(change);
            }
            return;
        }
        // ReadDirectoryChangesW may give only Modify(Any).
        EventKind::Modify(_) => WorkspaceChangeKind::Changed,
        EventKind::Any | EventKind::Other => WorkspaceChangeKind::Any,
    };
    for path in &event.paths {
        if let Some(relative) = filtered_relative(root, path) {
            accept(WorkspaceFileChange {
                path: relative,
                from: None,
                kind,
            });
        } else if kind == WorkspaceChangeKind::Any && path == root {
            accept(wildcard_change());
        }
    }
}

fn wildcard_change() -> WorkspaceFileChange {
    WorkspaceFileChange {
        path: WILDCARD_PATH.to_owned(),
        from: None,
        kind: WorkspaceChangeKind::Any,
    }
}

/// Workspace-relative `/`-separated path for an absolute event path under
/// `root`, or `None` when it is outside the workspace, the root itself, or
/// contains a non-normal component (`..`). Never returns absolute paths.
pub fn workspace_relative(root: &Path, path: &Path) -> Option<String> {
    relative_name(root, path, false)
}

fn ignored_name(name: &str, ignored: &[&str]) -> bool {
    #[cfg(windows)]
    {
        ignored
            .iter()
            .any(|candidate| name.eq_ignore_ascii_case(candidate))
    }
    #[cfg(not(windows))]
    {
        ignored.contains(&name)
    }
}

/// True when any path segment is an ignored directory name or the basename is
/// an ignored noise file.
pub fn is_ignored_relative(relative: &str) -> bool {
    let last = relative.rsplit('/').next().unwrap_or(relative);
    ignored_name(last, IGNORED_FILE_NAMES)
        || relative
            .split('/')
            .any(|part| ignored_name(part, IGNORED_DIR_NAMES))
}

fn filtered_relative(root: &Path, path: &Path) -> Option<String> {
    relative_name(root, path, true)
}

fn relative_name(root: &Path, path: &Path, filter: bool) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    if filter && ignored_name(relative.file_name()?.to_str()?, IGNORED_FILE_NAMES) {
        return None;
    }
    // Check each component before allocation. A Unix backslash or a lossy
    // replacement character must never retarget a tab to a different file.
    for part in relative.components() {
        let name = match part {
            Component::Normal(value) => value.to_str()?,
            Component::CurDir => continue,
            _ => return None,
        };
        if filter && ignored_name(name, IGNORED_DIR_NAMES) || name.contains('\\') {
            return None;
        }
    }
    let mut parts = relative.components().filter_map(|part| match part {
        Component::Normal(name) => name.to_str(),
        _ => None,
    });
    let first = parts.next()?;
    let mut name = String::with_capacity(relative.as_os_str().len());
    name.push_str(first);
    for part in parts {
        name.push('/');
        name.push_str(part);
    }
    Some(name)
}

/// Rename mapping. Linux/Windows backends pair `[from, to]`; macOS FSEvents
/// emits unpaired `Modify(Name)` per path (`from` is then `None`). A move
/// across the ignored/outside boundary is reported as the side we can see
/// (`removed` when the old path leaves the viewed tree, `created` when a path
/// enters it).
fn rename_change(workspace_root: &Path, paths: &[PathBuf]) -> Option<WorkspaceFileChange> {
    let first = paths.first()?;
    if paths.len() == 1 {
        return Some(WorkspaceFileChange {
            path: filtered_relative(workspace_root, first)?,
            from: None,
            kind: WorkspaceChangeKind::Renamed,
        });
    }
    let from = filtered_relative(workspace_root, first);
    let to = filtered_relative(workspace_root, paths.last()?);
    match (from, to) {
        (Some(from), Some(to)) if from == to => Some(WorkspaceFileChange {
            path: to,
            from: None,
            kind: WorkspaceChangeKind::Changed,
        }),
        (Some(from), Some(to)) => Some(WorkspaceFileChange {
            path: to,
            from: Some(from),
            kind: WorkspaceChangeKind::Renamed,
        }),
        (Some(from), None) => Some(WorkspaceFileChange {
            path: from,
            from: None,
            kind: WorkspaceChangeKind::Removed,
        }),
        (None, Some(to)) => Some(WorkspaceFileChange {
            path: to,
            from: None,
            kind: WorkspaceChangeKind::Created,
        }),
        (None, None) => None,
    }
}

/// Debounced batch accumulator. Pure and time-injectable so the quiet-window,
/// max-latency, de-duplication, ordering and cap rules are unit-testable
/// without sleeping.
#[derive(Debug, Default)]
pub struct WatchBatch {
    changes: BTreeMap<String, WorkspaceFileChange>,
    first_at: Option<Instant>,
    last_at: Option<Instant>,
    overflow: bool,
}

impl WatchBatch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Add one change. A later change for the same path replaces the earlier
    /// kind (last observation wins: e.g. FSEvents' create+modify burst on one
    /// write becomes `changed`; create+remove becomes `removed`).
    pub fn push(&mut self, change: WorkspaceFileChange, now: Instant) {
        if self.first_at.is_none() {
            self.first_at = Some(now);
        }
        self.last_at = Some(now);
        if self.overflow {
            return;
        }
        if !self.changes.contains_key(&change.path) && self.changes.len() >= MAX_PENDING_PATHS {
            self.overflow = true;
            return;
        }
        self.changes.insert(change.path.clone(), change);
    }

    /// True once the quiet window elapsed since the last event or the hard
    /// batch-latency bound elapsed since the first one.
    pub fn should_flush(&self, now: Instant) -> bool {
        let (Some(first), Some(last)) = (self.first_at, self.last_at) else {
            return false;
        };
        now.saturating_duration_since(last) >= Duration::from_millis(WATCH_DEBOUNCE_MS)
            || now.saturating_duration_since(first) >= Duration::from_millis(WATCH_MAX_BATCH_MS)
    }

    /// Earliest instant at which [`Self::should_flush`] becomes true.
    pub fn flush_deadline(&self) -> Option<Instant> {
        let first = self.first_at?;
        let last = self.last_at?;
        let quiet = last + Duration::from_millis(WATCH_DEBOUNCE_MS);
        let hard = first + Duration::from_millis(WATCH_MAX_BATCH_MS);
        Some(quiet.min(hard))
    }

    /// Consume the batch into the wire payload. `count` is the number of
    /// distinct tracked paths; `paths` is sorted and capped at
    /// [`MAX_CHANGED_PATHS`]; `truncated` is true when anything was dropped.
    pub fn take(&mut self, workspace: &str, seq: u64) -> Option<WorkspaceFilesChangedEvent> {
        self.first_at = None;
        self.last_at = None;
        self.overflow = false;
        if self.changes.is_empty() {
            return None;
        }
        let changes = std::mem::take(&mut self.changes);
        let count = changes.len();
        let truncated = count > MAX_CHANGED_PATHS;
        let paths = changes.into_values().take(MAX_CHANGED_PATHS).collect();
        Some(WorkspaceFilesChangedEvent {
            workspace: workspace.to_owned(),
            paths,
            count,
            truncated,
            seq,
        })
    }
}

// Pending paths live in one bounded map, even when the worker is inside
// a slow event sink. The channel holds only a single wakeup. The first
// accepted path starts the timer. Later arrivals can only move the quiet
// deadline forward, so the worker can recheck at its original deadline.
#[derive(Default)]
struct Inbox {
    pending: Mutex<WatchBatch>,
}

enum Delivery {
    Empty,
    Wait(Duration),
    Ready(WatchBatch),
}

impl Inbox {
    fn receive(&self, root: &Path, item: notify::Result<Event>, wake: &SyncSender<()>) {
        // No filesystem probes. Ignored events do not touch the mutex.
        let mut pending = None;
        let mut start = false;
        let mut accept = |change| {
            let batch = pending.get_or_insert_with(|| {
                let batch = self
                    .pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                start = batch.is_empty();
                batch
            });
            batch.push(change, Instant::now());
        };
        match item {
            Ok(event) => visit_changes(root, &event, accept),
            // A backend error can mean events were lost. Recheck all open
            // views using the normal bounded, debounced rescan signal.
            // Never forward or log raw errors, which can include full paths.
            Err(_) => accept(wildcard_change()),
        }
        drop(pending);
        if start {
            let _ = wake.try_send(());
        }
    }

    fn next(&self, now: Instant) -> Delivery {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(deadline) = pending.flush_deadline() else {
            return Delivery::Empty;
        };
        let wait = deadline.saturating_duration_since(now);
        if wait.is_zero() {
            Delivery::Ready(std::mem::take(&mut *pending))
        } else {
            Delivery::Wait(wait)
        }
    }
}

fn run_watch_worker(
    inbox: Arc<Inbox>,
    workspace_key: String,
    receiver: Receiver<()>,
    sink: Arc<dyn WorkspaceFilesEventSink>,
    stop: Arc<AtomicBool>,
) {
    let mut seq = 0u64;
    while receiver.recv().is_ok() {
        while !stop.load(Ordering::Acquire) {
            match inbox.next(Instant::now()) {
                Delivery::Ready(mut batch) => {
                    // Sorting, truncating, IPC and dropping the old batch
                    // all happen outside the producer lock.
                    seq = seq.saturating_add(1);
                    if let Some(event) = batch.take(&workspace_key, seq) {
                        if stop.load(Ordering::Acquire) {
                            return;
                        }
                        sink.files_changed(&event);
                    }
                    break;
                }
                Delivery::Wait(wait) => {
                    if matches!(
                        receiver.recv_timeout(wait),
                        Err(RecvTimeoutError::Disconnected)
                    ) {
                        return;
                    }
                }
                Delivery::Empty => break,
            }
        }
        if stop.load(Ordering::Acquire) {
            return;
        }
    }
}

/// Live recursive watcher for one workspace. Dropping it stops the backend and
/// joins the worker thread; call [`WorkspaceWatcher::stop`] to observe the
/// cleanup synchronously before dropping.
pub struct WorkspaceWatcher {
    root: PathBuf,
    workspace_key: String,
    stop: Arc<AtomicBool>,
    watcher: Option<RecommendedWatcher>,
    worker: Option<JoinHandle<()>>,
}

impl WorkspaceWatcher {
    /// Start watching `workspace_root` recursively and deliver debounced
    /// batches to `sink`. Returns a clean `Err` when the root is missing/not a
    /// directory, the backend cannot be created or the watch cannot be
    /// installed — never panics.
    pub fn start(
        workspace_root: &Path,
        sink: Arc<dyn WorkspaceFilesEventSink>,
    ) -> Result<Self, String> {
        let root = canonicalize_workspace(workspace_root).map_err(|error| {
            format!(
                "cannot watch workspace `{}`: {error}",
                workspace_root.display()
            )
        })?;
        if !root.is_dir() {
            return Err(format!(
                "cannot watch workspace `{}`: not a directory",
                root.display()
            ));
        }
        let workspace_key = opencode_core::normalize_path(&root);
        let (sender, receiver) = mpsc::sync_channel(1);
        let inbox = Arc::new(Inbox::default());
        let producer = Arc::clone(&inbox);
        let watched = root.clone();
        // Access events (open/close) are noisy and irrelevant; metadata-only
        // changes do not alter file content, so they are masked out too.
        // Create/remove/data/name events are everything the UI reacts to.
        let mask = EventKindMask::CREATE
            | EventKindMask::REMOVE
            | EventKindMask::MODIFY_DATA
            | EventKindMask::MODIFY_NAME;
        let config = Config::default().with_event_kinds(mask);
        let mut watcher = RecommendedWatcher::new(
            move |result: notify::Result<Event>| {
                producer.receive(&watched, result, &sender);
            },
            config,
        )
        .map_err(|error| format!("cannot start the workspace watcher: {error}"))?;
        watcher
            .watch(&root, RecursiveMode::Recursive)
            .map_err(|error| format!("cannot watch workspace `{}`: {error}", root.display()))?;
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let workspace_key = workspace_key.clone();
            let stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("truongcode-workspace-watch".to_owned())
                .spawn(move || run_watch_worker(inbox, workspace_key, receiver, sink, stop))
                .map_err(|error| format!("cannot start the workspace watcher thread: {error}"))?
        };
        Ok(Self {
            root,
            workspace_key,
            stop,
            watcher: Some(watcher),
            worker: Some(worker),
        })
    }

    /// Normalized canonical workspace root this watcher reports.
    pub fn workspace_key(&self) -> &str {
        &self.workspace_key
    }

    /// Canonical workspace root being watched.
    pub fn workspace_root(&self) -> &Path {
        &self.root
    }

    /// Stop the backend and join the worker. Idempotent; after it returns no
    /// further events are delivered.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Dropping the backend stops its runloop thread and releases the last
        // event sender, so the worker's blocking `recv` unblocks; then join.
        self.watcher.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for WorkspaceWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, DataChange, RemoveKind};
    use std::time::Duration;
    use tempfile::TempDir;

    const WAIT: Duration = Duration::from_secs(8);

    #[derive(Default)]
    struct RecordingWatchSink {
        events: Mutex<Vec<WorkspaceFilesChangedEvent>>,
    }

    impl RecordingWatchSink {
        fn events(&self) -> Vec<WorkspaceFilesChangedEvent> {
            self.events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }

        fn len(&self) -> usize {
            self.events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len()
        }

        fn wait_for(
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
                std::thread::sleep(Duration::from_millis(15));
            }
        }
    }

    impl WorkspaceFilesEventSink for RecordingWatchSink {
        fn files_changed(&self, event: &WorkspaceFilesChangedEvent) {
            self.events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(event.clone());
        }
    }

    fn event(kind: EventKind, paths: &[&Path]) -> Event {
        let mut event = Event::new(kind);
        event.paths = paths.iter().map(|path| path.to_path_buf()).collect();
        event
    }

    fn change(path: &str, kind: WorkspaceChangeKind) -> WorkspaceFileChange {
        WorkspaceFileChange {
            path: path.to_owned(),
            from: None,
            kind,
        }
    }

    fn scratch_root() -> (TempDir, PathBuf) {
        let temp = TempDir::new().expect("temp workspace");
        let root = canonicalize_workspace(temp.path()).expect("canonical temp workspace");
        (temp, root)
    }

    // --- pure mapping / filter rules ------------------------------------

    #[test]
    fn relative_mapping_is_workspace_relative_and_rejects_escapes() {
        let root = Path::new("/work/project");
        assert_eq!(
            workspace_relative(root, Path::new("/work/project/src/app.ts")),
            Some("src/app.ts".to_owned())
        );
        assert_eq!(
            workspace_relative(root, Path::new("/work/project/./docs/./a.md")),
            Some("docs/a.md".to_owned())
        );
        // Outside, parent traversal, the root itself and sibling prefixes are rejected.
        assert_eq!(
            workspace_relative(root, Path::new("/work/project-other/a.ts")),
            None
        );
        assert_eq!(workspace_relative(root, Path::new("/work/a.ts")), None);
        assert_eq!(
            workspace_relative(root, Path::new("/work/project/../secret.txt")),
            None
        );
        assert_eq!(workspace_relative(root, Path::new("/work/project")), None);
    }

    #[test]
    fn ignored_dirs_and_noise_files_are_dropped_but_opencode_is_kept() {
        for noisy in [
            ".git/HEAD",
            ".git",
            "node_modules",
            "node_modules/pkg/index.js",
            "packages/app/node_modules/x.js",
            "target/debug/app",
            "dist/index.html",
            "build/out.js",
            ".next/server/page.js",
            ".turbo/cache/x",
            ".cache/y",
            "vendor/lib/z.go",
            ".truongcode/state.json",
            "sub/__pycache__/a.pyc",
            "sub/.venv/bin/python",
            "src/.DS_Store",
            "Thumbs.db",
        ] {
            assert!(
                is_ignored_relative(noisy),
                "{noisy} must be ignored by the watcher"
            );
        }
        for watched in [
            ".opencode/commands/review.md",
            ".opencode/agents/qa.md",
            "src/app.ts",
            "README.md",
            ".github/workflows/ci.yml",
            ".env.example",
            "targets/not-target.txt",
            "build.rs",
            "src/node_modules_helper.ts",
            "vendor.md",
        ] {
            assert!(!is_ignored_relative(watched), "{watched} must stay watched");
        }
    }

    #[test]
    fn event_kinds_map_to_coarse_kinds_and_ignore_access() {
        let root = Path::new("/work/project");
        let created = changes_for_event(
            root,
            &event(
                EventKind::Create(CreateKind::File),
                &[Path::new("/work/project/new.txt")],
            ),
        );
        assert_eq!(
            created,
            vec![WorkspaceFileChange {
                path: "new.txt".to_owned(),
                from: None,
                kind: WorkspaceChangeKind::Created,
            }]
        );
        let modified = changes_for_event(
            root,
            &event(
                EventKind::Modify(ModifyKind::Data(DataChange::Content)),
                &[Path::new("/work/project/src/a.ts")],
            ),
        );
        assert_eq!(modified[0].kind, WorkspaceChangeKind::Changed);
        let windows_modified = changes_for_event(
            root,
            &event(
                EventKind::Modify(ModifyKind::Any),
                &[Path::new("/work/project/src/a.ts")],
            ),
        );
        assert_eq!(windows_modified, modified);
        let unknown = changes_for_event(
            root,
            &event(EventKind::Any, &[Path::new("/work/project/src/a.ts")]),
        );
        assert_eq!(unknown, vec![change("src/a.ts", WorkspaceChangeKind::Any)]);
        let removed = changes_for_event(
            root,
            &event(
                EventKind::Remove(RemoveKind::File),
                &[Path::new("/work/project/old.txt")],
            ),
        );
        assert_eq!(removed[0].kind, WorkspaceChangeKind::Removed);
        let access = changes_for_event(
            root,
            &event(
                EventKind::Access(notify::event::AccessKind::Open(
                    notify::event::AccessMode::Read,
                )),
                &[Path::new("/work/project/a.ts")],
            ),
        );
        assert!(access.is_empty(), "access events must never reach the UI");
    }

    #[test]
    fn ignored_and_outside_paths_never_enter_a_batch() {
        let root = Path::new("/work/project");
        let changes = changes_for_event(
            root,
            &event(
                EventKind::Modify(ModifyKind::Data(DataChange::Content)),
                &[
                    Path::new("/work/project/src/a.ts"),
                    Path::new("/work/project/node_modules/pkg/index.js"),
                    Path::new("/work/project/.git/index"),
                    Path::new("/elsewhere/secret.txt"),
                    Path::new("/work/project-other/x.ts"),
                ],
            ),
        );
        assert_eq!(
            changes,
            vec![change("src/a.ts", WorkspaceChangeKind::Changed)]
        );
    }

    #[test]
    fn real_rescan_and_any_root_events_become_a_wildcard() {
        let root = Path::new("/work/project");
        let mut rescan = event(EventKind::Other, &[Path::new("/work/project/src")]);
        rescan.attrs.set_flag(notify::event::Flag::Rescan);
        assert_eq!(
            changes_for_event(root, &rescan),
            vec![WorkspaceFileChange {
                path: ".".to_owned(),
                from: None,
                kind: WorkspaceChangeKind::Any,
            }]
        );
        let any_root =
            changes_for_event(root, &event(EventKind::Any, &[Path::new("/work/project")]));
        assert_eq!(
            any_root,
            vec![WorkspaceFileChange {
                path: ".".to_owned(),
                from: None,
                kind: WorkspaceChangeKind::Any,
            }]
        );
    }

    #[test]
    fn paired_and_unpaired_renames_map_to_renamed_or_boundary_changes() {
        let root = Path::new("/work/project");
        let paired = changes_for_event(
            root,
            &event(
                EventKind::Modify(ModifyKind::Name(notify::event::RenameMode::Both)),
                &[
                    Path::new("/work/project/src/old.ts"),
                    Path::new("/work/project/src/new.ts"),
                ],
            ),
        );
        assert_eq!(
            paired,
            vec![WorkspaceFileChange {
                path: "src/new.ts".to_owned(),
                from: Some("src/old.ts".to_owned()),
                kind: WorkspaceChangeKind::Renamed,
            }]
        );
        // macOS FSEvents: unpaired path, no `from`.
        let unpaired = changes_for_event(
            root,
            &event(
                EventKind::Modify(ModifyKind::Name(notify::event::RenameMode::Any)),
                &[Path::new("/work/project/src/moved.ts")],
            ),
        );
        assert_eq!(
            unpaired,
            vec![WorkspaceFileChange {
                path: "src/moved.ts".to_owned(),
                from: None,
                kind: WorkspaceChangeKind::Renamed,
            }]
        );
        // Moving a watched file into an ignored/outside destination: the old path vanished.
        let into_ignored = changes_for_event(
            root,
            &event(
                EventKind::Modify(ModifyKind::Name(notify::event::RenameMode::Both)),
                &[
                    Path::new("/work/project/notes.md"),
                    Path::new("/work/project/node_modules/notes.md"),
                ],
            ),
        );
        assert_eq!(
            into_ignored,
            vec![change("notes.md", WorkspaceChangeKind::Removed)]
        );
        // Moving an ignored/outside path into the workspace: the new path appeared.
        let out_of_ignored = changes_for_event(
            root,
            &event(
                EventKind::Modify(ModifyKind::Name(notify::event::RenameMode::Both)),
                &[
                    Path::new("/work/project/dist/bundle.js"),
                    Path::new("/work/project/release.js"),
                ],
            ),
        );
        assert_eq!(
            out_of_ignored,
            vec![change("release.js", WorkspaceChangeKind::Created)]
        );
    }

    // --- batch rules -----------------------------------------------------

    #[test]
    fn batch_dedupes_last_kind_wins_and_sorts_by_path() {
        let base = Instant::now();
        let mut batch = WatchBatch::new();
        batch.push(change("src/b.ts", WorkspaceChangeKind::Created), base);
        batch.push(change("src/a.ts", WorkspaceChangeKind::Changed), base);
        batch.push(
            change("src/b.ts", WorkspaceChangeKind::Changed),
            base + Duration::from_millis(20),
        );
        let payload = batch
            .take("/work/project", 7)
            .expect("non-empty batch yields an event");
        assert_eq!(payload.workspace, "/work/project");
        assert_eq!(payload.seq, 7);
        assert_eq!(payload.count, 2);
        assert!(!payload.truncated);
        assert_eq!(
            payload.paths,
            vec![
                change("src/a.ts", WorkspaceChangeKind::Changed),
                change("src/b.ts", WorkspaceChangeKind::Changed),
            ]
        );
        assert!(batch.take("/work/project", 8).is_none());
        assert!(!batch.should_flush(Instant::now() + Duration::from_secs(5)));
    }

    #[test]
    fn batch_debounce_quiet_window_and_hard_latency_bound() {
        let base = Instant::now();
        let mut batch = WatchBatch::new();
        assert!(!batch.should_flush(base));
        assert!(batch.flush_deadline().is_none());
        batch.push(change("a.txt", WorkspaceChangeKind::Changed), base);
        assert!(!batch.should_flush(base + Duration::from_millis(WATCH_DEBOUNCE_MS - 1)));
        assert_eq!(
            batch.flush_deadline(),
            Some(base + Duration::from_millis(WATCH_DEBOUNCE_MS))
        );
        assert!(batch.should_flush(base + Duration::from_millis(WATCH_DEBOUNCE_MS)));
        // A new event resets the quiet window, but the hard bound still caps it.
        batch.push(
            change("b.txt", WorkspaceChangeKind::Changed),
            base + Duration::from_millis(100),
        );
        assert!(!batch.should_flush(base + Duration::from_millis(WATCH_DEBOUNCE_MS)));
        assert!(batch.should_flush(base + Duration::from_millis(100 + WATCH_DEBOUNCE_MS)));
        let mut continuous = WatchBatch::new();
        let mut at = base;
        for index in 0..20 {
            continuous.push(
                change(&format!("burst-{index}.txt"), WorkspaceChangeKind::Changed),
                at,
            );
            at += Duration::from_millis(100);
        }
        // The last event was at base+1900: quiet would end at +2050, but the
        // first was at base, so the hard bound flushes at base+600.
        assert!(continuous.should_flush(base + Duration::from_millis(WATCH_MAX_BATCH_MS)));
        assert_eq!(
            continuous.flush_deadline(),
            Some(base + Duration::from_millis(WATCH_MAX_BATCH_MS))
        );
    }

    #[test]
    fn batch_caps_paths_at_200_and_reports_count_and_truncation() {
        let base = Instant::now();
        let mut batch = WatchBatch::new();
        for index in 0..250 {
            batch.push(
                change(&format!("src/{index:03}.txt"), WorkspaceChangeKind::Changed),
                base,
            );
        }
        let payload = batch.take("/work/project", 1).expect("payload");
        assert_eq!(payload.count, 250);
        assert_eq!(payload.paths.len(), MAX_CHANGED_PATHS);
        assert!(payload.truncated);
        assert_eq!(payload.paths[0].path, "src/000.txt");
        assert_eq!(payload.paths[199].path, "src/199.txt");
        assert!(payload
            .paths
            .iter()
            .all(|entry| !entry.path.ends_with("200.txt")));
        // The next batch starts clean.
        batch.push(change("after.txt", WorkspaceChangeKind::Created), base);
        let next = batch.take("/work/project", 2).expect("second payload");
        assert_eq!(next.seq, 2);
        assert_eq!(next.count, 1);
        assert!(!next.truncated);
    }

    #[test]
    fn batch_hard_caps_pending_paths_on_huge_bursts() {
        let base = Instant::now();
        let mut batch = WatchBatch::new();
        for index in 0..(MAX_PENDING_PATHS + 500) {
            batch.push(
                change(
                    &format!("huge/{index:05}.txt"),
                    WorkspaceChangeKind::Created,
                ),
                base,
            );
        }
        let payload = batch.take("/work/project", 1).expect("payload");
        assert_eq!(payload.count, MAX_PENDING_PATHS);
        assert_eq!(payload.paths.len(), MAX_CHANGED_PATHS);
        assert!(payload.truncated);
    }

    #[test]
    fn watcher_errors_rescan_once_per_batch_without_forwarding_paths() {
        let root = Path::new("/work");
        let inbox = Inbox::default();
        let (tx, rx) = mpsc::sync_channel(1);
        for _ in 0..1000 {
            let error = notify::Error::generic("private error").add_path(root.join("secrets.txt"));
            inbox.receive(root, Err(error), &tx);
        }
        rx.try_recv().unwrap();
        assert!(rx.try_recv().is_err());
        let deadline = inbox.pending.lock().unwrap().flush_deadline().unwrap();
        let Delivery::Ready(mut batch) = inbox.next(deadline) else {
            panic!("a failed backend must wake the existing rescan path");
        };
        let report = batch.take("work", 7).unwrap();
        assert_eq!(report.paths, vec![wildcard_change()]);
        assert_eq!(report.count, 1);
        assert!(!report.truncated);
        assert!(matches!(inbox.next(deadline), Delivery::Empty));

        let ordinary = event(EventKind::Any, &[Path::new("/work/file.rs")]);
        inbox.receive(root, Ok(ordinary), &tx);
        rx.try_recv().unwrap();
        inbox.receive(root, Err(notify::Error::generic("unreadable")), &tx);
        assert!(rx.try_recv().is_err());
        let report = inbox.pending.lock().unwrap().take("work", 8).unwrap();
        assert_eq!(report.paths.len(), 2);
        assert!(report.paths.contains(&wildcard_change()));
        assert!(report.paths.iter().any(|change| change.path == "file.rs"));
    }

    #[test]
    fn ignored_build_churn_never_wakes_the_worker_or_defers_a_real_change() {
        let root = Path::new("/work");
        let inbox = Inbox::default();
        let (tx, rx) = mpsc::sync_channel(1);
        let ignored = event(
            EventKind::Any,
            &[
                Path::new("/work/node_modules/a/index.js"),
                Path::new("/work/crates/target/a.o"),
                Path::new("/outside/no.txt"),
            ],
        );
        for _ in 0..1000 {
            inbox.receive(root, Ok(ignored.clone()), &tx);
        }
        assert!(rx.try_recv().is_err());
        assert!(matches!(inbox.next(Instant::now()), Delivery::Empty));
        let real = event(EventKind::Any, &[Path::new("/work/.opencode/agent.json")]);
        inbox.receive(root, Ok(real), &tx);
        rx.try_recv().unwrap();
        let deadline = inbox.pending.lock().unwrap().flush_deadline().unwrap();
        inbox.receive(root, Ok(ignored.clone()), &tx);
        assert_eq!(
            inbox.pending.lock().unwrap().flush_deadline(),
            Some(deadline)
        );
        assert!(matches!(inbox.next(deadline), Delivery::Ready(_)));
        let mut rescan = ignored;
        rescan.attrs.set_flag(notify::event::Flag::Rescan);
        inbox.receive(root, Ok(rescan), &tx);
        rx.try_recv().unwrap();
        let mut batch = inbox.pending.lock().unwrap();
        assert_eq!(
            batch.take("work", 1).unwrap().paths,
            vec![wildcard_change()]
        );
    }

    #[test]
    fn blocked_delivery_coalesces_to_one_wake_and_one_bounded_successor() {
        let root = Path::new("/work");
        let inbox = Inbox::default();
        let (tx, rx) = mpsc::sync_channel(1);
        let path = Path::new("/work/test");
        for _ in 0..10000 {
            inbox.receive(root, Ok(event(EventKind::Any, &[path])), &tx);
        }
        rx.try_recv().unwrap();
        inbox.receive(
            root,
            Ok(event(EventKind::Remove(RemoveKind::File), &[path])),
            &tx,
        );
        assert!(rx.try_recv().is_err());
        let after_burst = || Instant::now() + Duration::from_millis(WATCH_MAX_BATCH_MS);
        let Delivery::Ready(mut first) = inbox.next(after_burst()) else {
            panic!("batch did not become ready")
        };
        let mut burst = Event::new(EventKind::Any);
        burst.paths = (0..MAX_PENDING_PATHS * 3)
            .map(|n| root.join(n.to_string()))
            .collect();
        inbox.receive(root, Ok(burst), &tx);
        assert_eq!(
            inbox.pending.lock().unwrap().changes.len(),
            MAX_PENDING_PATHS
        );
        rx.try_recv().unwrap();
        assert!(rx.try_recv().is_err());
        assert_eq!(
            first.take("work", 1).unwrap().paths,
            vec![change("test", WorkspaceChangeKind::Removed)]
        );
        let Delivery::Ready(mut second) = inbox.next(after_burst()) else {
            panic!("successor lost")
        };
        let data = second.take("work", 2).unwrap();
        assert_eq!(data.count, MAX_PENDING_PATHS);
        assert_eq!(data.paths.len(), MAX_CHANGED_PATHS);
        assert!(data.truncated);
        inbox.receive(root, Ok(event(EventKind::Any, &[path])), &tx);
        rx.try_recv().unwrap();
        assert!(matches!(inbox.next(after_burst()), Delivery::Ready(_)));
    }

    #[cfg(unix)]
    #[test]
    fn ambiguous_names_never_refresh_a_different_file() {
        use std::os::unix::ffi::OsStrExt;
        let root = Path::new("/work");
        let bytes = std::ffi::OsStr::from_bytes(b"/work/a\xff.rs");
        let changes = changes_for_event(
            root,
            &event(
                EventKind::Any,
                &[
                    Path::new(r"/work/a\b.rs"),
                    Path::new(bytes),
                    Path::new("/work/a/b.rs"),
                ],
            ),
        );
        assert_eq!(changes, vec![change("a/b.rs", WorkspaceChangeKind::Any)]);
    }

    #[cfg(windows)]
    #[test]
    fn windows_ignored_inputs_follow_directory_case_and_preserve_visible_rename() {
        let root = Path::new(r"C:\work");
        let changes = changes_for_event(
            root,
            &event(
                EventKind::Modify(ModifyKind::Name(notify::event::RenameMode::Both)),
                &[
                    Path::new(r"C:\work\.GIT\index"),
                    Path::new(r"C:\work\src\App.rs"),
                ],
            ),
        );
        assert_eq!(
            changes,
            vec![change("src/App.rs", WorkspaceChangeKind::Created)]
        );
        assert!(is_ignored_relative("out/NODE_MODULES/.bin/tool"));
        assert!(is_ignored_relative("THUMBS.DB"));
    }

    #[test]
    fn payload_serializes_in_the_documented_camel_free_wire_shape() {
        let payload = WorkspaceFilesChangedEvent {
            workspace: "/work/project".to_owned(),
            paths: vec![
                WorkspaceFileChange {
                    path: "src/new.ts".to_owned(),
                    from: Some("src/old.ts".to_owned()),
                    kind: WorkspaceChangeKind::Renamed,
                },
                change("gone.md", WorkspaceChangeKind::Removed),
            ],
            count: 2,
            truncated: false,
            seq: 4,
        };
        let value = serde_json::to_value(&payload).expect("serialize payload");
        assert_eq!(
            value,
            serde_json::json!({
                "workspace": "/work/project",
                "paths": [
                    {"path": "src/new.ts", "from": "src/old.ts", "kind": "renamed"},
                    {"path": "gone.md", "kind": "removed"},
                ],
                "count": 2,
                "truncated": false,
                "seq": 4,
            })
        );
        let decoded: WorkspaceFilesChangedEvent =
            serde_json::from_value(value).expect("deserialize payload");
        assert_eq!(decoded, payload);
        // The pre-T105/unknown kind is rejected rather than silently accepted.
        let bad = serde_json::json!({"workspace": "/w", "paths": [{"path": "a", "kind": "exploded"}], "count": 1, "truncated": false, "seq": 1});
        assert!(serde_json::from_value::<WorkspaceFilesChangedEvent>(bad).is_err());
    }

    #[test]
    fn missing_or_non_directory_roots_fail_cleanly_without_starting_a_watcher() {
        let sink: Arc<dyn WorkspaceFilesEventSink> = Arc::new(RecordingWatchSink::default());
        let missing = std::env::temp_dir().join(format!(
            "truongcode-t105-missing-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let error = match WorkspaceWatcher::start(&missing, Arc::clone(&sink)) {
            Ok(_) => panic!("watching a missing directory must fail"),
            Err(error) => error,
        };
        assert!(error.contains("cannot watch workspace"), "error: {error}");
        let (_temp, root) = scratch_root();
        let file = root.join("not-a-dir.txt");
        std::fs::write(&file, "x").expect("write file");
        let error = match WorkspaceWatcher::start(&file, sink) {
            Ok(_) => panic!("watching a file must fail"),
            Err(error) => error,
        };
        assert!(error.contains("not a directory"), "error: {error}");
    }

    // --- real notify watcher against temp workspaces ---------------------

    #[test]
    fn real_watcher_reports_create_modify_remove_with_relative_paths() {
        let (_temp, root) = scratch_root();
        let sink = Arc::new(RecordingWatchSink::default());
        let sink_dyn: Arc<dyn WorkspaceFilesEventSink> = sink.clone();
        let mut watcher = WorkspaceWatcher::start(&root, sink_dyn).expect("start watcher");
        let key = opencode_core::normalize_path(&root);
        assert_eq!(watcher.workspace_key(), key);
        std::thread::sleep(Duration::from_millis(250));

        // Create.
        std::fs::write(root.join("notes.md"), "one\n").expect("write notes.md");
        let created = sink.wait_for(
            "create notes.md",
            |event| event.paths.iter().any(|entry| entry.path == "notes.md"),
            WAIT,
        );
        assert_eq!(created.workspace, key);
        assert_eq!(created.seq, 1, "first batch is seq 1");
        assert_eq!(created.count, created.paths.len());
        assert!(!created.truncated);
        let entry = created
            .paths
            .iter()
            .find(|entry| entry.path == "notes.md")
            .expect("notes.md entry");
        assert!(
            matches!(
                entry.kind,
                WorkspaceChangeKind::Created | WorkspaceChangeKind::Changed
            ),
            "create/modify burst maps to created or changed, got {:?}",
            entry.kind
        );
        assert!(entry.from.is_none());
        assert!(created.paths.iter().all(|entry| {
            !entry.path.starts_with('/') && !entry.path.contains("..") && !entry.path.is_empty()
        }));

        // Let any trailing FSEvents events for the create settle, then modify.
        std::thread::sleep(Duration::from_millis(450));
        let before_modify = sink.len();
        std::fs::write(root.join("notes.md"), "two\n").expect("modify notes.md");
        let modified = sink.wait_for(
            "modify notes.md",
            |event| {
                event.seq > created.seq
                    && event.paths.iter().any(|entry| {
                        entry.path == "notes.md" && entry.kind == WorkspaceChangeKind::Changed
                    })
            },
            WAIT,
        );
        assert!(modified.seq > created.seq);
        assert!(sink.len() > before_modify);

        // Remove: the batch that mentions notes.md after the deletion must say removed.
        std::thread::sleep(Duration::from_millis(450));
        std::fs::remove_file(root.join("notes.md")).expect("remove notes.md");
        let removed = sink.wait_for(
            "remove notes.md",
            |event| {
                event.seq > modified.seq
                    && event.paths.iter().any(|entry| {
                        entry.path == "notes.md" && entry.kind == WorkspaceChangeKind::Removed
                    })
            },
            WAIT,
        );
        assert_eq!(removed.workspace, key);
        assert!(removed.seq > modified.seq);
        watcher.stop();
        // After stop, no further events for further writes.
        let after_stop = sink.len();
        std::fs::write(root.join("after-stop.txt"), "x").expect("write after stop");
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(sink.len(), after_stop, "stopped watcher must not deliver");
    }

    #[test]
    fn real_watcher_coalesces_a_rapid_burst_into_one_batch() {
        let (_temp, root) = scratch_root();
        let sink = Arc::new(RecordingWatchSink::default());
        let sink_dyn: Arc<dyn WorkspaceFilesEventSink> = sink.clone();
        let mut watcher = WorkspaceWatcher::start(&root, sink_dyn).expect("start watcher");
        std::thread::sleep(Duration::from_millis(300));

        // Ten writes inside ~60 ms: the 150 ms quiet window coalesces them.
        for index in 0..10 {
            std::fs::write(root.join("burst.txt"), format!("write {index}\n"))
                .expect("write burst");
            std::thread::sleep(Duration::from_millis(6));
        }
        sink.wait_for(
            "burst.txt",
            |event| event.paths.iter().any(|entry| entry.path == "burst.txt"),
            WAIT,
        );
        std::thread::sleep(Duration::from_millis(450));
        let events = sink.events();
        let mentioning: Vec<_> = events
            .iter()
            .filter(|event| event.paths.iter().any(|entry| entry.path == "burst.txt"))
            .collect();
        assert_eq!(
            mentioning.len(),
            1,
            "one rapid burst must coalesce into one event: {events:?}"
        );
        let entries: Vec<_> = mentioning[0]
            .paths
            .iter()
            .filter(|entry| entry.path == "burst.txt")
            .collect();
        assert_eq!(entries.len(), 1, "the path is de-duplicated in a batch");
        assert_eq!(
            mentioning[0].paths.len(),
            mentioning[0].count,
            "count matches the de-duplicated entries"
        );
        watcher.stop();
    }

    #[test]
    fn real_watcher_ignores_noisy_dirs_but_watches_opencode() {
        let (_temp, root) = scratch_root();
        let sink = Arc::new(RecordingWatchSink::default());
        let sink_dyn: Arc<dyn WorkspaceFilesEventSink> = sink.clone();
        let mut watcher = WorkspaceWatcher::start(&root, sink_dyn).expect("start watcher");
        std::thread::sleep(Duration::from_millis(300));

        for (dir, file) in [
            ("node_modules/pkg", "index.js"),
            (".git/objects", "deadbeef"),
            ("target/debug", "app"),
            ("dist", "bundle.js"),
            ("build", "out.js"),
            (".next/server", "page.js"),
            (".turbo", "cache"),
            (".cache", "entry"),
            ("vendor", "lib.go"),
            (".truongcode", "state.json"),
            ("node_modules/nested", "x.js"),
            (".git/nested", "x"),
        ] {
            let folder = root.join(dir);
            std::fs::create_dir_all(&folder).expect("mkdir noisy dir");
            std::fs::write(folder.join(file), "noise").expect("write noisy file");
        }
        std::thread::sleep(Duration::from_millis(700));
        assert!(
            sink.events().is_empty(),
            "noisy dirs must not produce events, saw {:?}",
            sink.events()
        );
        // `.opencode` is a real user-edited surface and must be reported.
        std::fs::create_dir_all(root.join(".opencode/commands")).expect("mkdir .opencode");
        std::fs::write(root.join(".opencode/commands/review.md"), "review").expect("write command");
        let event = sink.wait_for(
            ".opencode command",
            |event| {
                event
                    .paths
                    .iter()
                    .any(|entry| entry.path == ".opencode/commands/review.md")
            },
            WAIT,
        );
        assert!(event.paths.iter().all(|entry| {
            !entry.path.contains("node_modules")
                && !entry.path.starts_with(".git/")
                && !entry.path.starts_with("target/")
                && !entry.path.starts_with("dist/")
                && !entry.path.starts_with("build/")
                && !entry.path.starts_with(".next/")
                && !entry.path.starts_with("vendor/")
        }));
        watcher.stop();
    }

    #[test]
    fn real_watcher_reports_renames_and_never_leaks_outside_paths() {
        let (_temp, root) = scratch_root();
        let sibling = root
            .parent()
            .expect("root parent")
            .join(format!("truongcode-t105-sibling-{}", std::process::id()));
        std::fs::create_dir_all(&sibling).expect("mkdir sibling");
        let sink = Arc::new(RecordingWatchSink::default());
        let sink_dyn: Arc<dyn WorkspaceFilesEventSink> = sink.clone();
        let mut watcher = WorkspaceWatcher::start(&root, sink_dyn).expect("start watcher");
        std::thread::sleep(Duration::from_millis(300));

        std::fs::write(root.join("old-name.txt"), "content\n").expect("write old");
        sink.wait_for(
            "create old-name.txt",
            |event| event.paths.iter().any(|entry| entry.path == "old-name.txt"),
            WAIT,
        );
        std::thread::sleep(Duration::from_millis(450));
        std::fs::rename(root.join("old-name.txt"), root.join("new-name.txt")).expect("rename");
        let renamed = sink.wait_for(
            "rename new-name.txt",
            |event| {
                event.paths.iter().any(|entry| {
                    entry.path == "new-name.txt" || entry.from.as_deref() == Some("old-name.txt")
                })
            },
            WAIT,
        );
        let entry = renamed
            .paths
            .iter()
            .find(|entry| {
                entry.path == "new-name.txt" || entry.from.as_deref() == Some("old-name.txt")
            })
            .expect("rename entry");
        assert!(
            matches!(
                entry.kind,
                WorkspaceChangeKind::Renamed
                    | WorkspaceChangeKind::Created
                    | WorkspaceChangeKind::Changed
            ),
            "rename should surface as renamed/created/changed, got {:?}",
            entry.kind
        );
        if let Some(from) = &entry.from {
            assert_eq!(from, "old-name.txt");
            assert_eq!(entry.kind, WorkspaceChangeKind::Renamed);
        }

        // A sibling directory outside the workspace is never watched/reported.
        for entry in sink.events() {
            assert!(!entry.paths.is_empty() || entry.count == 0);
            for change in &entry.paths {
                assert!(
                    !change.path.starts_with('/') && !change.path.contains(".."),
                    "event path must be workspace-relative: {change:?}"
                );
                assert!(!change.path.contains("sibling"), "{change:?}");
            }
        }
        std::fs::write(sibling.join("outside.txt"), "outside").expect("write sibling");
        std::thread::sleep(Duration::from_millis(700));
        assert!(
            sink.events().iter().all(|event| event
                .paths
                .iter()
                .all(|change| change.path != "outside.txt")),
            "a sibling workspace must never leak into events"
        );
        watcher.stop();
        let _ = std::fs::remove_dir_all(&sibling);
    }

    #[test]
    fn real_watcher_stops_old_events_when_switched_to_another_workspace() {
        let (_temp_a, root_a) = scratch_root();
        let (_temp_b, root_b) = scratch_root();
        let sink = Arc::new(RecordingWatchSink::default());
        let sink_dyn: Arc<dyn WorkspaceFilesEventSink> = sink.clone();

        let mut watcher_a =
            WorkspaceWatcher::start(&root_a, Arc::clone(&sink_dyn)).expect("start A");
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(root_a.join("a.txt"), "a").expect("write a");
        let event_a = sink.wait_for(
            "workspace A event",
            |event| event.paths.iter().any(|entry| entry.path == "a.txt"),
            WAIT,
        );
        assert_eq!(event_a.workspace, opencode_core::normalize_path(&root_a));

        // Switch: stop A, start B.
        watcher_a.stop();
        std::thread::sleep(Duration::from_millis(300));
        let baseline = sink.len();
        std::fs::write(root_a.join("a-after-stop.txt"), "a").expect("write a after stop");
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(
            sink.len(),
            baseline,
            "no events may arrive from the stopped workspace"
        );

        let mut watcher_b = WorkspaceWatcher::start(&root_b, sink_dyn).expect("start B");
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(root_a.join("a-while-b.txt"), "a").expect("write a while B");
        std::fs::write(root_b.join("b.txt"), "b").expect("write b");
        let event_b = sink.wait_for(
            "workspace B event",
            |event| event.paths.iter().any(|entry| entry.path == "b.txt"),
            WAIT,
        );
        assert_eq!(event_b.workspace, opencode_core::normalize_path(&root_b));
        std::thread::sleep(Duration::from_millis(400));
        let after_switch = &sink.events()[baseline..];
        assert!(
            after_switch
                .iter()
                .all(|event| event.workspace == opencode_core::normalize_path(&root_b)),
            "events after the switch must only belong to B: {after_switch:?}"
        );
        assert!(
            after_switch.iter().all(|event| event
                .paths
                .iter()
                .all(|entry| entry.path != "a-while-b.txt")),
            "old workspace writes must stay silent after the switch"
        );
        watcher_b.stop();
    }

    #[test]
    fn real_watcher_drop_joins_worker_and_emits_nothing_more() {
        let (_temp, root) = scratch_root();
        let sink = Arc::new(RecordingWatchSink::default());
        let sink_dyn: Arc<dyn WorkspaceFilesEventSink> = sink.clone();
        let watcher = WorkspaceWatcher::start(&root, sink_dyn).expect("start watcher");
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(root.join("dropped.txt"), "x").expect("write");
        sink.wait_for(
            "event before drop",
            |event| event.paths.iter().any(|entry| entry.path == "dropped.txt"),
            WAIT,
        );
        std::thread::sleep(Duration::from_millis(300));
        let before_drop = sink.len();
        drop(watcher); // Drop runs stop(): backend + worker joined.
        std::fs::write(root.join("after-drop.txt"), "x").expect("write after drop");
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(sink.len(), before_drop);
    }
}
