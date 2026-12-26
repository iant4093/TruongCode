//! A dropped spawn_blocking join does not stop its worker. File commits
//! therefore retain the very same path guards until the worker exits, even
//! if the entire turn task is aborted. The normal Stop path also waits for
//! the actual tool result, so a completed edit isn't reported as discarded.
use std::{cell::Cell, future::Future, sync::Arc};
use tokio::{sync::OwnedMutexGuard, task::JoinHandle};
use tokio_util::sync::CancellationToken;

type Locks = Vec<OwnedMutexGuard<()>>;

tokio::task_local! {
    // Each scope belongs to one future, including when siblings are polled
    // by the same task or nested agents use the same runtime thread.
    static COMMITTING: Cell<bool>;
    static PATHS: Arc<Locks>;
}

pub(super) async fn interruptible<T>(
    stop: &CancellationToken,
    call_cancel: &CancellationToken,
    call: impl Future<Output = T>,
) -> Option<T> {
    COMMITTING
        .scope(Cell::new(false), async {
            tokio::pin!(call);
            tokio::select! {
                biased;
                _ = stop.cancelled() => {
                    // Signal the worker before waiting for its real result.
                    // It may need to roll back while still holding path locks.
                    call_cancel.cancel();
                    if COMMITTING.with(Cell::get) {
                        Some(call.await)
                    } else {
                        None
                    }
                }
                output = &mut call => Some(output),
            }
        })
        .await
}

pub(super) async fn with_paths<T>(guards: Locks, call: impl Future<Output = T>) -> T {
    PATHS.scope(Arc::new(guards), call).await
}

/// Start a file transaction after authorization, snapshots, and formatting.
///
/// Only for local path-locked tools. Check for cancellation inside the worker
/// before writing each file and finish any rollback there. After this point
/// the tool must not prompt or perform uninterruptible auxiliary work. When
/// called outside the runner this behaves like tokio::task::spawn_blocking.
pub fn spawn_file_commit<T: Send + 'static>(
    commit: impl FnOnce() -> T + Send + 'static,
) -> JoinHandle<T> {
    let guards = PATHS.try_with(Arc::clone).ok();
    if guards.is_some() {
        let _ = COMMITTING.try_with(|started| started.set(true));
    }
    tokio::task::spawn_blocking(move || {
        let _held = guards;
        commit()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::{oneshot, Mutex};

    #[tokio::test]
    async fn dropping_join_does_not_release_the_workers_path_lock() {
        let lock = Arc::new(Mutex::new(()));
        let guards = vec![lock.clone().lock_owned().await];
        let (started, wait) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        let task = tokio::spawn(with_paths(guards, async move {
            spawn_file_commit(move || {
                started.send(()).unwrap();
                let _ = resume.blocking_recv();
            })
            .await
        }));
        wait.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(lock.try_lock().is_err());
        release.send(()).unwrap();
        drop(
            tokio::time::timeout(std::time::Duration::from_secs(5), lock.lock())
                .await
                .unwrap(),
        );
    }

    #[tokio::test]
    async fn cancellation_before_commit_discards_pending_work() {
        let token = CancellationToken::new();
        let call_cancel = CancellationToken::new();
        let lock = Arc::new(Mutex::new(()));
        let guards = vec![lock.clone().lock_owned().await];
        let stopped = interruptible(
            &token,
            &call_cancel,
            with_paths(guards, async {
                token.cancel();
                std::future::pending::<()>().await;
                spawn_file_commit(|| unreachable!()).await
            }),
        )
        .await;
        assert!(stopped.is_none());
        assert!(call_cancel.is_cancelled());
        assert!(lock.try_lock().is_ok());
    }
}
