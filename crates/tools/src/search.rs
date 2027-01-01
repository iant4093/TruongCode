//! Shared pagination, cancellation and guarded dispatch for native searches.
use crate::path_guard::{guard_workspace_path, DenyFilter, GuardedPath};
mod exclude;
mod page;
pub(crate) use exclude::schema as exclude_schema;
use globset::{GlobBuilder, GlobMatcher};
use ignore::WalkBuilder;
use opencode_core::{normalize_path, PermissionAction, ToolContext, ToolError, ToolOutput};
pub(crate) use page::{AgentPage, Ranked};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io;
use std::path::{Path, PathBuf};
use tokio::sync::Semaphore;

/// A bare file name matches at any depth. A path pattern is relative to
/// the directory being searched, even if removing leading "./" segments
/// leaves no separator. This is a matcher, never a path to open.
#[derive(Debug)]
pub(crate) struct FilePattern {
    matcher: GlobMatcher,
    basename_only: bool,
}

impl FilePattern {
    pub(crate) fn new(pattern: &str) -> Result<Self, globset::Error> {
        let basename_only = !pattern.contains(['/', '\\']);
        let mut body = pattern;
        while let Some(tail) = body
            .strip_prefix('.')
            .and_then(|s| s.strip_prefix(std::path::is_separator))
        {
            body = tail.trim_start_matches(std::path::is_separator);
        }
        // A directory marker alone must not turn into a wildcard. Globset
        // treats ! and # as literal characters, including after a root marker.
        let matcher = GlobBuilder::new(if body.trim().is_empty() {
            pattern
        } else {
            body
        })
        .literal_separator(true)
        .build()?
        .compile_matcher();
        Ok(Self {
            matcher,
            basename_only,
        })
    }

    pub(crate) fn matches(&self, path: &Path, root: &Path) -> bool {
        if self.basename_only || path == root {
            return path
                .file_name()
                .is_some_and(|name| self.matcher.is_match(Path::new(name)));
        }
        path.strip_prefix(root)
            .is_ok_and(|relative| self.matcher.is_match(relative))
    }
}

// A grep can retain up to 64 MiB of candidate paths plus a 16 MiB line
// buffer. Share a small FIFO admission limit across scans in all chats,
// never across unrelated tools or while a user reviews permission.
const SCAN_LIMIT: usize = 4;
static SCANS: Semaphore = Semaphore::const_new(SCAN_LIMIT);

#[cfg(windows)]
use crate::file_io::metadata_identity;

#[cfg(unix)]
fn metadata_identity(path: &Path) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = path.symlink_metadata()?;
    if metadata.is_symlink() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((metadata.dev(), metadata.ino()))
}

/// Only filesystem identities cross approval and queue waits. No directory
/// pins or content handles are kept for queued or unanswered requests.
#[derive(PartialEq, Eq)]
pub(crate) struct Roots {
    workspace: PathBuf,
    owner: (u64, u64),
    target: Option<(u64, u64)>,
}

impl Roots {
    pub(crate) fn inspect(ctx: &ToolContext, guarded: &GuardedPath) -> Result<Self, ToolError> {
        let workspace = ctx.workspace_root.canonicalize()?;
        if !guarded.canonical.starts_with(&workspace) {
            return Err(ToolError::InvalidInput("Search workspace changed".into()));
        }
        let owner = metadata_identity(&workspace)?;
        let target = if workspace == guarded.canonical {
            Some(owner)
        } else {
            match metadata_identity(&guarded.canonical) {
                Ok(key) => Some(key),
                // A still-missing root keeps the tool's usual typed errors.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    None
                }
                Err(error) => return Err(error.into()),
            }
        };
        Ok(Self {
            workspace,
            owner,
            target,
        })
    }
}

/// A model may quote a page number or a match flag. Only interpret a
/// canonical decimal or lowercase boolean in a field owned by this search.
/// Keep paths, patterns, exclude rules and hidden-file visibility untouched.
pub(crate) fn arguments<T: serde::de::DeserializeOwned>(
    mut args: Value,
    counts: &[&str],
    flags: &[&str],
) -> Result<T, ToolError> {
    if let Value::Object(fields) = &mut args {
        for (key, value) in fields {
            let Value::String(text) = value else { continue };
            let key = key.as_str();
            if matches!(key, "offset" | "limit") || counts.contains(&key) {
                // Match JSON's unambiguous integer spelling and safe range.
                if text.len() <= 16
                    && (text == "0" || !text.starts_with('0'))
                    && text.bytes().all(|c| c.is_ascii_digit())
                {
                    if let Ok(n @ 0..=9_007_199_254_740_991) = text.parse::<u64>() {
                        *value = Value::from(n);
                        continue;
                    }
                }
                return Err(ToolError::InvalidArguments(format!(
                    "Invalid arguments: expected a nonnegative integer for {key}"
                )));
            }
            if flags.contains(&key) {
                *value = match text.as_str() {
                    "true" => Value::Bool(true),
                    "false" => Value::Bool(false),
                    _ => {
                        return Err(ToolError::InvalidArguments(format!(
                            "Invalid arguments: expected a boolean for {key}"
                        )))
                    }
                };
            }
        }
    }
    serde_json::from_value(args)
        .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct Options {
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub exclude: exclude::Exclusions,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Clone, Copy)]
pub(crate) struct Page {
    pub offset: usize,
    pub limit: usize,
}

impl Options {
    pub fn page(&self, cap: usize) -> Result<Page, ToolError> {
        let offset = self.offset.unwrap_or(1);
        let limit = self.limit.unwrap_or(cap);
        if offset == 0 || limit == 0 {
            return Err(ToolError::InvalidInput(
                "offset and limit must be positive integers".into(),
            ));
        }
        Ok(Page {
            offset,
            limit: limit.min(cap),
        })
    }

    pub fn walker(&self, root: &GuardedPath, filter: DenyFilter) -> WalkBuilder {
        self.walker_filtered(root, filter, |_| true)
    }

    /// Additional restrictions may only narrow the ordinary search.
    pub(crate) fn walker_filtered(
        &self,
        root: &GuardedPath,
        filter: DenyFilter,
        include: impl Fn(&ignore::DirEntry) -> bool + Send + Sync + 'static,
    ) -> WalkBuilder {
        let root = root.clone();
        let mut builder = WalkBuilder::new(&root.logical);
        let exclude = self.exclude.clone();
        builder
            .hidden(!self.hidden)
            .git_ignore(true)
            .git_global(false)
            .git_exclude(true)
            .ignore(true)
            .parents(true)
            .require_git(false)
            .follow_links(false)
            .filter_entry(move |entry| {
                if entry.depth() == 0 {
                    return true;
                }
                if entry.file_name() == ".git"
                    || !include(entry)
                    || exclude.matches(
                        entry.path(),
                        &root.logical,
                        entry.file_type().is_some_and(|kind| kind.is_dir()),
                    )
                {
                    return false;
                }
                let path = entry.path();
                if entry.path_is_symlink() {
                    return filter.visible_link(path);
                }
                // follow_links(false) keeps every non-link descendant under
                // the same physical root, even when the root is an alias.
                path.strip_prefix(&root.logical)
                    .is_ok_and(|suffix| filter.visible(path, &root.canonical.join(suffix)))
            });
        builder
    }
}

impl Page {
    /// A grep result may include several context lines. Cut between
    /// matches only. The cursor advances by matches even when the runner
    /// has room for just the first group and the continuation.
    pub fn finish_groups(
        &self,
        mut rows: Vec<String>,
        mut more: bool,
        empty: &str,
        metadata: Value,
    ) -> Result<ToolOutput, ToolError> {
        use crate::truncate::MAX_TOOL_OUTPUT_LINES;
        let mut lines: usize = rows.iter().map(|row| row.lines().count()).sum();
        while lines + usize::from(more) > MAX_TOOL_OUTPUT_LINES {
            if rows.len() <= 1 {
                return Err(ToolError::InvalidInput("One result exceeds the preview line limit. Reduce the number of context lines.".into()));
            }
            if let Some(row) = rows.pop() {
                lines -= row.lines().count();
            }
            more = true;
        }
        self.finish(rows, more, empty, metadata)
    }

    pub fn finish(
        &self,
        mut rows: Vec<String>,
        mut more: bool,
        empty: &str,
        mut metadata: Value,
    ) -> Result<ToolOutput, ToolError> {
        use crate::truncate::MAX_TOOL_OUTPUT_BYTES;
        // Never let the generic tool spill cut through a path or skip
        // results in the middle of a numbered page.
        let mut bytes = rows.iter().map(String::len).sum::<usize>() + rows.len().saturating_sub(1);
        // Reserve the separator, continuation and any usize offset.
        while bytes > MAX_TOOL_OUTPUT_BYTES - if more { 80 } else { 0 } {
            if rows.len() <= 1 {
                return Err(ToolError::InvalidInput(
                    "One result exceeds 32 KiB. Use a shorter path or reduce the preview width."
                        .into(),
                ));
            }
            if let Some(row) = rows.pop() {
                bytes -= row.len() + 1;
            }
            more = true;
        }
        let count = rows.len();
        metadata["count"] = json!(count);
        metadata["truncated"] = json!(more);
        metadata["offset"] = json!(self.offset);
        if more {
            let next = self.offset.saturating_add(count);
            metadata["next_offset"] = json!(next);
            rows.push(format!(
                "(Results are truncated: continue with offset={next}.)"
            ));
        }
        Ok(ToolOutput {
            content: if rows.is_empty() {
                empty.to_owned()
            } else {
                rows.join("\n")
            },
            metadata,
            diff: None,
            truncated: more,
            documents: Vec::new(),
            recordings: Vec::new(),
            images: Vec::new(),
        })
    }
}

pub(crate) async fn run(
    ctx: &ToolContext,
    action: PermissionAction,
    path: Option<String>,
    job: impl FnOnce(GuardedPath, ToolContext, DenyFilter) -> Result<ToolOutput, ToolError>
        + Send
        + 'static,
) -> Result<ToolOutput, ToolError> {
    run_with_slots(&SCANS, ctx, action, path, job).await
}

async fn run_with_slots(
    slots: &'static Semaphore,
    ctx: &ToolContext,
    action: PermissionAction,
    path: Option<String>,
    job: impl FnOnce(GuardedPath, ToolContext, DenyFilter) -> Result<ToolOutput, ToolError>
        + Send
        + 'static,
) -> Result<ToolOutput, ToolError> {
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let input = path.unwrap_or_else(|| ".".to_owned());
    let guarded = guard_workspace_path(ctx, &input)?;
    let roots = Roots::inspect(ctx, &guarded)?;
    tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
        decision = guarded.check_permission(ctx, action) => decision?,
    }
    let permit = tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
        permit = slots.acquire() => permit.map_err(|_| ToolError::Other("Workspace search unavailable.".into()))?,
    };
    let mut worker = ctx.clone();
    worker.cancel = ctx.cancel.child_token();
    let _stop_on_drop = worker.cancel.clone().drop_guard();
    let task = tokio::task::spawn_blocking(move || {
        // Dropping a JoinHandle does not stop a running blocking task. Only
        // the worker may release its memory and concurrency allowance.
        let _permit = permit;
        if worker.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        if guard_workspace_path(&worker, &input)? != guarded
            || Roots::inspect(&worker, &guarded)? != roots
        {
            return Err(ToolError::InvalidInput(
                "Search path changed during approval or while queued".into(),
            ));
        }
        let filter = DenyFilter::new(&worker, action)?;
        if filter.blocked(&guarded) {
            return Err(ToolError::PermissionDenied {
                action,
                target: normalize_path(&guarded.logical),
            });
        }
        if worker.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        job(guarded, worker, filter)
    });
    tokio::select! {
        biased;
        _=ctx.cancel.cancelled()=>Err(ToolError::Cancelled),
        result=task=>result.map_err(|e|ToolError::Other(format!("Search worker failed: {e}")))?,
    }
}

/// Render a path for LLM-bound output with `/` separators: relative to the
/// working directory when it lives inside it, otherwise absolute.
pub(crate) fn display_path(path: &Path, working_dir: &Path) -> String {
    let name = match path.strip_prefix(working_dir) {
        Ok(relative) if !relative.as_os_str().is_empty() => normalize_path(relative),
        Ok(_) => ".".to_owned(),
        Err(_) => normalize_path(path),
    };
    // A literal line break or escape sequence in a filename must not
    // introduce a second result or a fake continuation marker.
    if name.chars().any(char::is_control) {
        let mut escaped = String::with_capacity(name.len());
        for c in name.chars() {
            if c.is_control() {
                escaped.extend(c.escape_default());
            } else {
                escaped.push(c);
            }
        }
        escaped
    } else {
        name
    }
}

/// A failed directory open at depth zero is a failed search. Continue past
/// inaccessible children and ignore-file diagnostics without publishing
/// the walker's nested paths or private OS error text.
pub(crate) fn walk_entry(
    entry: Result<ignore::DirEntry, ignore::Error>,
    root: &str,
) -> Result<Option<ignore::DirEntry>, ToolError> {
    match entry {
        Ok(entry) => Ok(Some(entry)),
        Err(error) if error.depth() == Some(0) => match error.io_error() {
            Some(io) => Err(ToolError::Io(format!(
                "Cannot search {root}: {}",
                io.kind()
            ))),
            None => Ok(None),
        },
        Err(_) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::agent::{AllowAllPermissionRequester, NoopFileTracker, NoopSnapshotManager};
    use opencode_core::{
        AgentMode, EventBus, PermissionDecision, PermissionError, PermissionRequest,
        PermissionRequester,
    };
    use std::future::{poll_fn, Future};
    use std::pin::Pin;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    };
    use std::task::Poll;
    use tokio::sync::{mpsc, oneshot};
    use uuid::Uuid;

    #[test]
    fn walk_failure_reports_only_the_requested_root_and_skips_descendant_errors() {
        let failure = |depth| {
            Err(ignore::Error::WithPath {
                path: PathBuf::from("/hidden/physical-target"),
                err: Box::new(ignore::Error::WithDepth {
                    depth,
                    err: Box::new(ignore::Error::Io(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "private OS details",
                    ))),
                }),
            })
        };
        assert!(matches!(walk_entry(failure(0), "selected"),
            Err(ToolError::Io(message)) if message==format!("Cannot search selected: {}",io::ErrorKind::PermissionDenied)));
        assert!(walk_entry(failure(1), "selected").unwrap().is_none());
        let temp = tempfile::TempDir::new().unwrap();
        let missing = temp.path().join("gone");
        let entry = WalkBuilder::new(&missing).build().next().unwrap();
        assert!(
            matches!(walk_entry(entry,"gone"),Err(ToolError::Io(msg)) if msg.starts_with("Cannot search gone"))
        );
    }

    fn context(root: &Path) -> ToolContext {
        ToolContext {
            session_id: Uuid::new_v4(),
            message_id: Uuid::new_v4(),
            call_id: "search-test".into(),
            workspace_root: root.to_owned(),
            working_dir: root.to_owned(),
            agent_mode: AgentMode::Explore,
            cancel: Default::default(),
            file_tracker: Arc::new(NoopFileTracker),
            snapshots: Arc::new(NoopSnapshotManager),
            lsp_client: None,
            permission_requester: Arc::new(AllowAllPermissionRequester),
            events: EventBus::default(),
        }
    }

    async fn poll_pending<T: Future>(mut request: Pin<&mut T>) {
        poll_fn(move |cx| {
            assert!(request.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
    }

    #[test]
    fn parallel_scans_keep_their_slot_until_the_blocking_worker_really_exits() {
        const LIMIT: usize = SCAN_LIMIT;
        assert_eq!(LIMIT, 4);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(LIMIT + 1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let root = tempfile::tempdir().unwrap();
            let (tx, mut entered) = mpsc::unbounded_channel();
            let mut active = Vec::new();
            for i in 0..LIMIT {
                let ctx = context(root.path());
                let cancel = ctx.cancel.clone();
                let (release, hold) = oneshot::channel::<()>();
                let started = tx.clone();
                let task = tokio::spawn(async move {
                    run(&ctx, PermissionAction::Grep, None, move |_, _, _| {
                        started.send(i).unwrap();
                        let _ = hold.blocking_recv();
                        Ok(ToolOutput::text("done"))
                    })
                    .await
                });
                assert_eq!(entered.recv().await, Some(i));
                active.push((cancel, task, release));
            }
            let ctx = context(root.path());
            let mut extra = Box::pin(run(&ctx, PermissionAction::Glob, None, move |_, _, _| {
                tx.send(LIMIT).unwrap();
                Ok(ToolOutput::text("extra"))
            }));
            poll_pending(extra.as_mut()).await;
            // Only one blocking thread remains. A prematurely dispatched
            // scan will run before this marker, without any timing guesses.
            tokio::task::spawn_blocking(|| ()).await.unwrap();
            assert!(matches!(
                entered.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
            let (cancel, task, release) = active.pop().unwrap();
            cancel.cancel();
            assert!(matches!(task.await.unwrap(), Err(ToolError::Cancelled)));
            poll_pending(extra.as_mut()).await;
            tokio::task::spawn_blocking(|| ()).await.unwrap();
            assert!(matches!(
                entered.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
            release.send(()).unwrap();
            assert_eq!(extra.await.unwrap().content, "extra");
            assert_eq!(entered.recv().await, Some(LIMIT));
            for (_, task, release) in active {
                release.send(()).unwrap();
                assert_eq!(task.await.unwrap().unwrap().content, "done");
            }
        });
    }

    #[tokio::test]
    async fn awaiting_a_search_approval_is_cancellable_and_reserves_no_worker() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        struct Ask(AtomicBool);
        #[async_trait::async_trait]
        impl PermissionRequester for Ask {
            async fn request(
                &self,
                _: PermissionRequest,
            ) -> Result<PermissionDecision, PermissionError> {
                self.0.store(true, Ordering::Release);
                std::future::pending().await
            }
        }
        let root = tempfile::tempdir().unwrap();
        let mut ctx = context(root.path());
        let policy = Arc::new(Ask(AtomicBool::new(false)));
        ctx.permission_requester = policy.clone();
        let mut scan = Box::pin(run_with_slots(
            &SLOTS,
            &ctx,
            PermissionAction::Grep,
            None,
            |_, _, _| panic!("unapproved search ran"),
        ));
        poll_pending(scan.as_mut()).await;
        assert!(policy.0.load(Ordering::Acquire));
        assert_eq!(SLOTS.available_permits(), 1);
        ctx.cancel.cancel();
        let result = poll_fn(|cx| Poll::Ready(scan.as_mut().poll(cx))).await;
        assert!(matches!(result, Poll::Ready(Err(ToolError::Cancelled))));
        assert_eq!(SLOTS.available_permits(), 1);
    }

    #[tokio::test]
    async fn queued_scans_are_fifo_and_cancelled_waiters_never_start() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        let held = SLOTS.acquire().await.unwrap();
        let root = tempfile::tempdir().unwrap();
        let ctx = context(root.path());
        let mut other = ctx.clone();
        other.cancel = ctx.cancel.child_token();
        let (tx, mut calls) = mpsc::unbounded_channel();
        let job = |i| {
            let started = tx.clone();
            move |_: GuardedPath, _: ToolContext, _: DenyFilter| {
                started.send(i).unwrap();
                Ok(ToolOutput::text("scanned"))
            }
        };
        let mut first = Box::pin(run_with_slots(
            &SLOTS,
            &ctx,
            PermissionAction::Grep,
            None,
            job(1),
        ));
        let mut skipped = Box::pin(run_with_slots(
            &SLOTS,
            &other,
            PermissionAction::Read,
            None,
            job(2),
        ));
        let mut last = Box::pin(run_with_slots(
            &SLOTS,
            &ctx,
            PermissionAction::Glob,
            None,
            job(3),
        ));
        poll_pending(first.as_mut()).await;
        poll_pending(skipped.as_mut()).await;
        poll_pending(last.as_mut()).await;
        other.cancel.cancel();
        assert!(matches!(skipped.await, Err(ToolError::Cancelled)));
        drop(held);
        // Poll the last request first. The first live waiter owns the permit.
        let (b, a) = tokio::join!(biased; last, first);
        assert_eq!(a.unwrap().content, "scanned");
        assert_eq!(b.unwrap().content, "scanned");
        assert_eq!(calls.try_recv(), Ok(1));
        assert_eq!(calls.try_recv(), Ok(3));
        assert!(calls.try_recv().is_err());
        assert_eq!(SLOTS.available_permits(), 1);
        assert!(!ctx.cancel.is_cancelled());
    }

    #[tokio::test]
    async fn dropping_an_active_scan_stops_only_that_worker_and_retains_its_slot() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        let root = tempfile::tempdir().unwrap();
        let ctx = context(root.path());
        let (release, hold) = oneshot::channel::<()>();
        let (tx, started) = oneshot::channel();
        let mut scan = Box::pin(run_with_slots(
            &SLOTS,
            &ctx,
            PermissionAction::Read,
            None,
            move |_, worker, _| {
                tx.send(worker.cancel).unwrap();
                let _ = hold.blocking_recv();
                Ok(ToolOutput::text("done"))
            },
        ));
        poll_pending(scan.as_mut()).await;
        let token = started.await.unwrap();
        assert!(!token.is_cancelled());
        drop(scan);
        assert!(token.is_cancelled());
        assert!(!ctx.cancel.is_cancelled());
        assert_eq!(SLOTS.available_permits(), 0);
        release.send(()).unwrap();
        drop(SLOTS.acquire().await.unwrap());
        assert_eq!(SLOTS.available_permits(), 1);
    }

    #[derive(Default)]
    struct Policy {
        deny_reads: AtomicBool,
        approvals: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl PermissionRequester for Policy {
        fn is_explicitly_denied(&self, action: PermissionAction, _: &str) -> bool {
            action == PermissionAction::Read && self.deny_reads.load(Ordering::Acquire)
        }

        async fn request(
            &self,
            _: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            self.approvals.fetch_add(1, Ordering::Relaxed);
            Ok(PermissionDecision::Allow)
        }
    }

    #[tokio::test]
    async fn waiting_search_rechecks_a_replaced_workspace_same_path_target_and_new_denials() {
        use std::fs;
        static SLOTS: Semaphore = Semaphore::const_new(1);
        enum Change {
            Workspace,
            Directory,
            File,
            Created,
            Rules,
        }
        for change in [
            Change::Workspace,
            Change::Directory,
            Change::File,
            Change::Created,
            Change::Rules,
        ] {
            let root = tempfile::tempdir().unwrap();
            let workspace = root.path().join("w");
            let old = root.path().join("old");
            let target = workspace.join("selected");
            fs::create_dir(&workspace).unwrap();
            match change {
                Change::File => fs::write(&target, "one").unwrap(),
                Change::Created => (),
                _ => fs::create_dir(&target).unwrap(),
            }
            let mut ctx = context(&workspace);
            let policy = Arc::new(Policy::default());
            ctx.permission_requester = policy.clone();
            let held = SLOTS.acquire().await.unwrap();
            let mut scan = Box::pin(run_with_slots(
                &SLOTS,
                &ctx,
                PermissionAction::Grep,
                Some("selected".into()),
                |_, _, _| panic!("a changed or denied root must not reach the search closure"),
            ));
            poll_pending(scan.as_mut()).await;
            assert_eq!(policy.approvals.load(Ordering::Relaxed), 1);
            match change {
                Change::Workspace => {
                    // Keep the selected directory's identity unchanged.
                    fs::rename(&workspace, &old).unwrap();
                    fs::create_dir(&workspace).unwrap();
                    fs::rename(old.join("selected"), &target).unwrap();
                }
                Change::Directory => {
                    fs::rename(&target, &old).unwrap();
                    fs::create_dir(&target).unwrap();
                }
                Change::File => {
                    fs::rename(&target, &old).unwrap();
                    fs::write(&target, "two").unwrap();
                }
                Change::Created => fs::create_dir(&target).unwrap(),
                Change::Rules => policy.deny_reads.store(true, Ordering::Release),
            }
            drop(held);
            let error = scan.await.unwrap_err();
            match change {
                Change::Rules => assert!(matches!(error, ToolError::PermissionDenied { .. })),
                _ => assert!(matches!(error, ToolError::InvalidInput(_))),
            }
            assert_eq!(policy.approvals.load(Ordering::Relaxed), 1);
            assert_eq!(SLOTS.available_permits(), 1);
        }
    }
}
