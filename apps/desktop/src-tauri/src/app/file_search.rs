//! A mounted file picker owns its sequence and the workspace it displays.
//! Blocking walks share a small worker pool, separate from transcript search.

use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};

use super::{
    review_export::context::visible_name, AgentRunner, AppRuntime, Inner, Runtime, SessionOwner,
    Uuid, DEFAULT_AGENT_ID,
};
use crate::session_search::SearchRequest;
use crate::workspace_files::{
    directory_page, search_interruptible, DirectoryPage, DirectoryQuery, TreeOwner,
    WorkspaceFileMatch,
};

const CHANGED: &str = "The workspace changed. Search files again.";

fn current(state: &Inner, runtime: &Arc<Runtime>) -> Result<(), String> {
    if state.retired
        || state.transitioning
        || state.display_switching
        || !state
            .runtime
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, runtime))
    {
        return Err(CHANGED.into());
    }
    Ok(())
}

const STALE_TREE: &str = "The file list changed. Refresh Files and try again.";

/// Borrow the ordinary listing as display proof. Reading a directory never
/// changes the current Git request, changes map, or listing ticket.
struct DirectoryOwner {
    runtime: Arc<Runtime>,
    listing: Arc<TreeOwner>,
    status_request: Uuid,
    runner: Option<Arc<AgentRunner>>,
    session: Option<SessionOwner>,
}

impl DirectoryOwner {
    fn owns(&self, state: &Inner) -> bool {
        state.tree_is_current(&self.runtime, self.runner.as_ref(), self.listing.ticket)
            && state.tree_owner.as_ref().is_some_and(|scope| {
                scope.status_request == self.status_request
                    && Arc::ptr_eq(&scope.listing, &self.listing)
            })
            && match (&self.session, &state.session) {
                (Some(owner), Some(row)) => {
                    owner.matches(row)
                        && self
                            .runner
                            .as_ref()
                            .is_some_and(|runner| runner.session_id() == row.id)
                }
                (None, None) => self.runner.is_none() && state.agent == DEFAULT_AGENT_ID,
                _ => false,
            }
    }

    fn current(&self, state: &tokio::sync::Mutex<Inner>) -> Result<(), String> {
        if !self.listing.current(&self.runtime)
            || self
                .session
                .as_ref()
                .is_some_and(|owner| owner.read(&self.runtime).is_err())
        {
            return Err(STALE_TREE.into());
        }
        let inner = state.blocking_lock();
        if !self.owns(&inner) || inner.check_local_root(&self.runtime).is_err() {
            return Err(STALE_TREE.into());
        }
        Ok(())
    }
}

impl AppRuntime {
    pub(crate) async fn list_workspace_directory(
        &self,
        workspace: &str,
        listing_ticket: Uuid,
        directory: DirectoryQuery,
        request: (&str, SearchRequest),
    ) -> Result<DirectoryPage, String> {
        if request.0 != "main"
            || workspace.is_empty()
            || listing_ticket.is_nil()
            || (!directory.folder.is_empty() && !visible_name(&directory.folder))
            || directory.focus.as_ref().is_some_and(|name| {
                directory.after.is_some()
                    || name.len() > 1024
                    || name.contains('/')
                    || !visible_name(name)
            })
            || directory.after.as_ref().is_some_and(|token| {
                token.len() > 72
                    || !token.split_once('-').is_some_and(|(offset, hash)| {
                        offset.parse::<usize>().is_ok_and(|n| n > 0)
                            && hash.len() == 64
                            && hash.bytes().all(|b| b.is_ascii_hexdigit())
                    })
            })
        {
            return Err(STALE_TREE.into());
        }
        let mut epoch = self.file_search_epoch.subscribe();
        let owner = {
            let state = self.inner.lock().await;
            let scope = state.tree_owner.as_ref().ok_or(STALE_TREE)?;
            let owner = DirectoryOwner {
                runtime: state.runtime.clone().ok_or(STALE_TREE)?,
                listing: scope.listing.clone(),
                status_request: scope.status_request,
                runner: state.runner.clone(),
                session: state.session.as_ref().map(SessionOwner::capture),
            };
            if owner.runtime.workspace_key != workspace
                || owner.listing.ticket != listing_ticket
                || !owner.owns(&state)
            {
                return Err(STALE_TREE.into());
            }
            Arc::new(owner)
        };
        let task = self.file_searches.start(Some(request))?;
        let state = Arc::clone(&self.inner);
        let active = owner.clone();
        #[cfg(test)]
        let before_delivery = self
            .file_searches
            .before_delivery
            .lock()
            .map_err(|_| STALE_TREE)?
            .take();
        let scan = task.run(move |cancelled| {
            active.current(&state)?;
            let page = directory_page(
                &active.runtime,
                active
                    .runner
                    .as_ref()
                    .map(|r| r.config().permission_requester.clone()),
                active.status_request,
                directory,
                cancelled,
            )?;
            #[cfg(test)]
            if let Some(pause) = before_delivery {
                pause();
            }
            active.current(&state)?;
            Ok(page)
        });
        let page = tokio::select! {
            biased;
            _ = epoch.changed() => return Err(STALE_TREE.into()),
            result = scan => result?,
        };
        if !owner.owns(&*self.inner.lock().await)
            || !owner.listing.current(&owner.runtime)
            || epoch.has_changed().unwrap_or(true)
        {
            return Err(STALE_TREE.into());
        }
        task.check()?;
        Ok(page)
    }

    pub(crate) async fn search_files_scoped(
        &self,
        query: &str,
        limit: Option<usize>,
        workspace: Option<&str>,
        request: Option<(&str, SearchRequest)>,
    ) -> Result<Vec<WorkspaceFileMatch>, String> {
        self.search_files_with(query, limit, workspace, request, search_interruptible)
            .await
    }

    async fn search_files_with(
        &self,
        query: &str,
        limit: Option<usize>,
        workspace: Option<&str>,
        request: Option<(&str, SearchRequest)>,
        walk: impl FnOnce(&Path, &str, Option<usize>, &AtomicBool) -> Vec<WorkspaceFileMatch>
            + Send
            + 'static,
    ) -> Result<Vec<WorkspaceFileMatch>, String> {
        if query.len() > 32 * 1024 {
            return Err("The file search is too long.".into());
        }
        if request.is_some() && workspace.is_none() {
            return Err(CHANGED.into());
        }
        let mut epoch = self.file_search_epoch.subscribe();
        let runtime = self.require_runtime().await?;
        current(&*self.inner.lock().await, &runtime)?;
        if workspace.is_some_and(|key| key.is_empty() || key != runtime.workspace_key) {
            return Err(CHANGED.into());
        }
        let task = self.file_searches.start(request)?;
        let owner = TreeOwner::capture(&runtime).ok_or(CHANGED)?;
        let state = Arc::clone(&self.inner);
        let active = Arc::clone(&runtime);
        let query = query.to_owned();
        let scan = task.run(move |cancelled| {
            current(&state.blocking_lock(), &active)?;
            if !owner.current(&active) {
                return Err(CHANGED.into());
            }
            let hits = walk(&active.workspace_root, &query, limit, cancelled);
            if !owner.current(&active) {
                return Err(CHANGED.into());
            }
            Ok(hits)
        });
        // Dropping SearchTask signals the walker even for older unkeyed requests.
        // Its worker slot stays with the blocking closure until that walk exits.
        let hits = tokio::select! {
            biased;
            _ = epoch.changed() => return Err(CHANGED.into()),
            result = scan => result?,
        };
        current(&*self.inner.lock().await, &runtime)?;
        if epoch.has_changed().unwrap_or(true) {
            return Err(CHANGED.into());
        }
        task.check()?;
        Ok(hits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bridge::test_support::RecordingSink,
        tests::{MockProvider, WorkspaceFixture},
    };
    use std::{
        sync::{atomic::Ordering, mpsc},
        time::Duration,
    };
    use tokio::sync::oneshot;

    fn directory(folder: &str, focus: Option<&str>, after: Option<&str>) -> DirectoryQuery {
        DirectoryQuery {
            folder: folder.into(),
            after: after.map(String::from),
            focus: focus.map(String::from),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn directory_pages_recheck_cancellation_epoch_and_listing_before_delivery() {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        std::fs::write(fixture.workspace_root().join("visible.txt"), "").expect("file");
        let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
        let key = host.bootstrap().await.expect("workspace").workspace_path;
        for scenario in 0..3 {
            let ticket = host
                .list_workspace_tree(None, Some(&key), None)
                .await
                .expect("tree")
                .git_ticket
                .expect("ticket");
            let req = SearchRequest {
                consumer: Uuid::new_v4(),
                sequence: 1,
            };
            let (sent, ready) = oneshot::channel();
            let (resume, pause) = mpsc::channel();
            *host.file_searches.before_delivery.lock().expect("barrier") =
                Some(Box::new(move || {
                    sent.send(()).expect("ready");
                    pause
                        .recv_timeout(Duration::from_secs(20))
                        .expect("release");
                }));
            let worker = {
                let host = host.clone();
                let key = key.clone();
                tokio::spawn(async move {
                    host.list_workspace_directory(
                        &key,
                        ticket,
                        directory("", None, None),
                        ("main", req),
                    )
                    .await
                })
            };
            ready.await.expect("reached delivery");
            match scenario {
                0 => host.file_searches.cancel("main", req).expect("cancel"),
                1 => host.file_search_epoch.send_replace(()),
                _ => {
                    host.list_workspace_tree(None, Some(&key), None)
                        .await
                        .expect("replaced listing");
                }
            }
            resume.send(()).expect("resume");
            assert!(worker.await.expect("completed").is_err(), "{scenario}");
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn directory_pages_reach_a_reviewed_source_beyond_the_first_two_thousand_without_changing_git(
    ) {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let root = fixture.workspace_root();
        let dir = root.join("popular");
        std::fs::create_dir(&dir).expect("popular folder");
        for i in 0..2025 {
            std::fs::write(dir.join(format!("item-{i:04}.rs")), "sample").expect("source");
        }
        std::fs::create_dir(root.join("z-other")).expect("other folder");
        std::fs::write(root.join("z-other/late.rs"), "later").expect("other source");
        let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
        let key = host.bootstrap().await.expect("workspace").workspace_path;
        let listing = host
            .list_workspace_tree(Some(20), Some(&key), None)
            .await
            .expect("listing");
        assert!(listing.truncated);
        let ticket = listing.git_ticket.expect("listing identity");
        // The initial parallel walker may visit files in any order.
        let omitted = (2000..2025)
            .rev()
            .map(|i| format!("item-{i:04}.rs"))
            .find(|name| !listing.files.iter().any(|row| row.name == *name))
            .expect("omitted source");
        let last = omitted.as_str();
        let revision = host
            .inner
            .lock()
            .await
            .tree_owner
            .as_ref()
            .expect("display owner")
            .status_request;
        let consumer = Uuid::new_v4();
        let next = |sequence| ("main", SearchRequest { consumer, sequence });
        let main = host
            .list_workspace_directory(&key, ticket, directory("", None, None), next(1))
            .await
            .expect("root names");
        assert!(main
            .entries
            .iter()
            .any(|entry| entry.directory && entry.name == "z-other"));
        let page = host
            .list_workspace_directory(
                &key,
                ticket,
                directory("popular", Some(last), None),
                next(2),
            )
            .await
            .expect("name beyond cap");
        assert_eq!(page.folder, "popular");
        assert_eq!(page.entries.len(), 200);
        assert_eq!(page.entries[0].name, "item-0000.rs");
        assert_eq!(page.selected.as_deref(), Some(last));
        let encoded = serde_json::to_string(&page).expect("metadata");
        assert!(!encoded.contains("sample") && !encoded.contains(&key));
        let cursor = page.next.as_deref().expect("more files");
        let second = host
            .list_workspace_directory(
                &key,
                ticket,
                directory("popular", None, Some(cursor)),
                next(3),
            )
            .await
            .expect("next names");
        assert_eq!(second.entries[0].name, "item-0200.rs");
        assert_ne!(page.next, second.next);
        let reviewed = host
            .read_workspace_file(&format!("popular/{last}"), Some(&key))
            .await
            .expect("explicit read");
        assert_eq!(reviewed.content, "sample");
        std::fs::write(dir.join("added.rs"), "changed").expect("changed folder");
        assert!(host
            .list_workspace_directory(
                &key,
                ticket,
                directory("popular", None, Some(cursor)),
                next(4)
            )
            .await
            .is_err());
        {
            let inner = host.inner.lock().await;
            let scope = inner.tree_owner.as_ref().expect("listing still active");
            assert_eq!(scope.status_request, revision);
            assert_eq!(scope.listing.ticket, ticket);
            assert!(scope.changes.is_none());
        }
        host.list_workspace_tree(Some(20), Some(&key), None)
            .await
            .expect("relist");
        assert!(host
            .list_workspace_directory(&key, ticket, directory("", None, None), next(5))
            .await
            .is_err());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn directory_pages_reject_wrong_scope_cancelled_requests_and_new_denials() {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let root = fixture.workspace_root();
        let second = fixture.add_workspace("other-tree");
        std::fs::create_dir_all(root.join("src/ignored")).expect("nested");
        for name in [
            "one.rs",
            "two.rs",
            "three.rs",
            ".env",
            "secret.pem",
            "ignored/no.rs",
        ] {
            std::fs::write(root.join("src").join(name), "private").expect("file");
        }
        std::fs::write(root.join(".gitignore"), "src/ignored/\n").expect("ignore");
        let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
        let key = host.bootstrap().await.expect("workspace").workspace_path;
        let ticket = host
            .list_workspace_tree(None, Some(&key), None)
            .await
            .expect("tree")
            .git_ticket
            .expect("ticket");
        let req = |sequence| SearchRequest {
            consumer: Uuid::new_v4(),
            sequence,
        };
        for (label, project, folder) in [
            ("secondary", key.as_str(), "src"),
            ("main", "other", "src"),
            ("main", &key, "../src"),
            ("main", &key, "src/ignored"),
            ("main", &key, "C:/src"),
            ("main", &key, "src:meta"),
        ] {
            assert!(host
                .list_workspace_directory(
                    project,
                    ticket,
                    directory(folder, None, None),
                    (label, req(1))
                )
                .await
                .is_err());
        }
        let cancelled = req(1);
        host.file_searches
            .cancel("main", cancelled)
            .expect("cancel");
        assert!(host
            .list_workspace_directory(
                &key,
                ticket,
                directory("src", None, None),
                ("main", cancelled)
            )
            .await
            .is_err());
        {
            use opencode_core::{
                permission::engine::{PermissionEngine, PermissionMode},
                PermissionAction, PermissionEffect, PermissionRule, PermissionScope,
            };
            let runtime = host.require_runtime().await.expect("runtime");
            let scoped = PermissionEngine::new(
                runtime.events.clone(),
                [PermissionRule {
                    action: PermissionAction::Read,
                    pattern: "src/t*.rs".into(),
                    effect: PermissionEffect::Deny,
                    scope: PermissionScope::Project,
                }],
                PermissionMode::NonInteractive,
            )
            .expect("scoped rules");
            let restricted = directory_page(
                &runtime,
                Some(Arc::new(scoped)),
                Uuid::new_v4(),
                directory("src", None, None),
                &AtomicBool::new(false),
            )
            .expect("agent scope");
            assert_eq!(restricted.entries.len(), 1);
            assert_eq!(restricted.entries[0].name, "one.rs");
        }
        let config = root.join("opencode.toml");
        let original = std::fs::read_to_string(&config).expect("config");
        std::fs::write(&config, format!("{original}\n[permissions]\nread = {{ 'src/one.rs' = 'deny' }}\nglob = {{ 'src/two.rs' = 'deny' }}\n")).expect("new restrictions");
        let fresh = host
            .list_workspace_directory(&key, ticket, directory("src", None, None), ("main", req(1)))
            .await
            .expect("restricted page");
        assert_eq!(fresh.entries.len(), 1);
        assert_eq!(fresh.entries[0].name, "three.rs");
        for denied in [
            "one.rs",
            "two.rs",
            ".env",
            "secret.pem",
            "ignored",
            "absent",
            "../three.rs",
        ] {
            assert!(
                host.list_workspace_directory(
                    &key,
                    ticket,
                    directory("src", Some(denied), None),
                    ("main", req(1))
                )
                .await
                .is_err(),
                "{denied}"
            );
        }
        std::fs::write(
            &config,
            format!("{original}\n[permissions]\nglob = {{ 'src' = 'deny' }}\n"),
        )
        .expect("deny parent");
        assert!(host
            .list_workspace_directory(&key, ticket, directory("src", None, None), ("main", req(1)))
            .await
            .is_err());
        assert!(host.pending_permissions().await.is_empty());
        host.open_workspace(&second.to_string_lossy())
            .await
            .expect("switch project");
        host.open_workspace(&key).await.expect("return");
        assert!(host
            .list_workspace_directory(&key, ticket, directory("", None, None), ("main", req(1)))
            .await
            .is_err());
        host.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn file_search_drops_superseded_results_and_stops_older_scans() {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        std::fs::write(fixture.workspace_root().join("same.txt"), "first").expect("sample");
        let second = fixture.add_workspace("second-picker");
        let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
        let consumer = uuid::Uuid::new_v4();
        for pass in 0..3 {
            let (started, ready) = oneshot::channel();
            let (resume, pause) = mpsc::channel();
            let (observed, stopped) = oneshot::channel();
            let task = tokio::spawn({
                let host = Arc::clone(&host);
                async move {
                    let key = host.bootstrap().await.expect("bootstrap").workspace_path;
                    // Include legacy unkeyed calls for shutdown and project changes.
                    let request = (pass == 0).then_some((
                        "main",
                        SearchRequest {
                            consumer,
                            sequence: 1,
                        },
                    ));
                    host.search_files_with(
                        "same",
                        None,
                        Some(&key),
                        request,
                        move |root, query, limit, flag| {
                            let hits = search_interruptible(root, query, limit, flag);
                            assert!(!flag.load(Ordering::Acquire));
                            started.send(()).expect("ready");
                            pause
                                .recv_timeout(Duration::from_secs(25))
                                .expect("continue");
                            observed.send(flag.load(Ordering::Acquire)).expect("report");
                            hits
                        },
                    )
                    .await
                }
            });
            ready.await.expect("entered scan");
            if pass == 0 {
                let key = host
                    .bootstrap()
                    .await
                    .expect("active project")
                    .workspace_path;
                let next = host
                    .search_files_scoped(
                        "same",
                        None,
                        Some(&key),
                        Some((
                            "main",
                            SearchRequest {
                                consumer,
                                sequence: 2,
                            },
                        )),
                    )
                    .await
                    .expect("new request");
                assert_eq!(next[0].path, "same.txt");
                resume.send(()).expect("resume");
                assert!(stopped.await.expect("cancel flag"));
                assert!(task.await.expect("earlier search").is_err());
            } else {
                if pass == 1 {
                    host.open_workspace(&second.to_string_lossy())
                        .await
                        .expect("move project");
                } else {
                    host.shutdown().await;
                }
                let err = tokio::time::timeout(Duration::from_secs(5), task)
                    .await
                    .expect("stop before blocking worker exits")
                    .expect("old task")
                    .expect_err("obsolete");
                assert_eq!(err, CHANGED);
                resume.send(()).expect("finish old walk");
                assert!(stopped.await.expect("cancel on owner change"));
            }
        }
        provider.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn file_search_rejects_replaced_directory_even_with_the_same_display_path() {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        std::fs::write(fixture.workspace_root().join("before.txt"), "one").expect("sample");
        let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
        let result = host
            .search_files_with("before", None, None, None, |root, q, limit, flag| {
                let hits = search_interruptible(root, q, limit, flag);
                assert_eq!(hits[0].path, "before.txt");
                std::fs::rename(root, root.with_file_name("old-root")).expect("move directory");
                std::fs::create_dir(root).expect("replace");
                hits
            })
            .await;
        assert_eq!(result.expect_err("new identity"), CHANGED);
        host.shutdown().await;
        provider.shutdown().await;
    }
}
