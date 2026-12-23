//! A mounted file picker owns its sequence and the workspace it displays.
//! Blocking walks share a small worker pool, separate from transcript search.

use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};

use super::{AppRuntime, Inner, Runtime};
use crate::session_search::SearchRequest;
use crate::workspace_files::{search_interruptible, TreeOwner, WorkspaceFileMatch};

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

impl AppRuntime {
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
