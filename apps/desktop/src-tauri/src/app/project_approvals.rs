//! One project review per main document. Only aggregate counts reach the UI.
//! A CLI or another window can change rows while a review is on screen.
use super::{AppRuntime, Inner, Runtime, SessionOwner};
use crate::worktrees::WorkspaceDirectory;
use opencode_storage::repository::ApprovalReview;
use serde::{Deserialize, Serialize};
use std::{
    sync::{atomic::Ordering, Arc, Weak},
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

pub(crate) const CHANGED: &str =
    "Could not confirm the saved approvals. Finish any active work and review this project again.";
const LIFETIME: Duration = Duration::from_secs(300);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    workspace_path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Forget {
    workspace_path: String,
    review_id: Uuid,
    group: String,
}

#[derive(Serialize)]
struct Group {
    group: String,
    count: usize,
}

#[derive(Serialize)]
pub(crate) struct Preview {
    review_id: Uuid,
    groups: Vec<Group>,
}

#[derive(Serialize)]
pub(crate) struct ResultCount {
    removed: usize,
}

#[derive(Default)]
pub(super) struct Slot {
    latest: Option<Uuid>,
    pending: Option<Pending>,
}

struct Pending {
    owner: Owner,
    directory: WorkspaceDirectory,
    review: ApprovalReview,
}

struct Owner {
    id: Uuid,
    window: u64,
    runtime: Weak<Runtime>,
    session: Option<SessionOwner>,
    expires_at: Instant,
    wall: SystemTime,
}

impl Owner {
    fn current(&self, host: &AppRuntime, state: &Inner) -> bool {
        state.project_approvals.latest == Some(self.id)
            && state.idle_for_maintenance()
            && state.aside.is_none()
            && self.window == host.review_window.load(Ordering::Acquire)
            && Instant::now() < self.expires_at
            && self.wall.elapsed().is_ok_and(|age| age < LIFETIME)
            && state
                .runtime
                .as_ref()
                .is_some_and(|r| self.runtime.ptr_eq(&Arc::downgrade(r)))
            && match (&self.session, &state.session) {
                (None, None) => true,
                (Some(owner), Some(row)) => owner.matches(row),
                _ => false,
            }
    }

    fn check_session(&self, runtime: &Runtime) -> Result<(), &'static str> {
        if let Some(owner) = &self.session {
            owner.read(runtime).map_err(|_| CHANGED)?;
        }
        Ok(())
    }
}

impl AppRuntime {
    pub(crate) async fn preview_project_approvals(
        self: &Arc<Self>,
        request: Target,
    ) -> Result<Preview, String> {
        let window = self.review_window.load(Ordering::Acquire);
        let id = Uuid::new_v4();
        let (owner, runtime) = {
            let mut state = self.inner.lock().await;
            let runtime = state.runtime.clone().ok_or(CHANGED)?;
            if runtime.workspace_key != request.workspace_path
                || self.review_window.load(Ordering::Acquire) != window
            {
                return Err(CHANGED.into());
            }
            state.project_approvals = Slot {
                latest: Some(id),
                pending: None,
            };
            let owner = Owner {
                id,
                window,
                runtime: Arc::downgrade(&runtime),
                session: state.session.as_ref().map(SessionOwner::capture),
                expires_at: Instant::now().checked_add(LIFETIME).ok_or(CHANGED)?,
                wall: SystemTime::now(),
            };
            if !owner.current(self, &state) || self.update_in_progress.load(Ordering::Acquire) {
                return Err(CHANGED.into());
            }
            (owner, runtime)
        };

        let pending = tokio::task::spawn_blocking(move || {
            let directory =
                WorkspaceDirectory::open(&runtime.workspace_root).map_err(|_| CHANGED)?;
            owner.check_session(&runtime)?;
            let review = runtime
                .repository
                .review_approvals(&runtime.workspace_key)
                .map_err(|_| CHANGED)?;
            if !directory.is_current() {
                return Err(CHANGED);
            }
            Ok(Pending {
                owner,
                directory,
                review,
            })
        })
        .await
        .map_err(|_| CHANGED)??;
        let mut state = self.inner.lock().await;
        if !pending.owner.current(self, &state) || self.update_in_progress.load(Ordering::Acquire) {
            return Err(CHANGED.into());
        }
        let groups = pending
            .review
            .counts()
            .iter()
            .map(|(group, &count)| Group {
                group: group.clone(),
                count,
            })
            .collect();
        state.project_approvals.pending = Some(pending);
        Ok(Preview {
            review_id: id,
            groups,
        })
    }

    pub(crate) async fn forget_project_approvals(
        self: &Arc<Self>,
        request: Forget,
    ) -> Result<ResultCount, String> {
        let (ticket, runtime) = {
            let mut state = self.inner.lock().await;
            if state.project_approvals.latest != Some(request.review_id) {
                return Err(CHANGED.into());
            }
            // Consume even a refused attempt, without consuming a newer review.
            let ticket = state.project_approvals.pending.take().ok_or(CHANGED)?;
            let runtime = state.runtime.clone().ok_or(CHANGED)?;
            if !ticket.owner.current(self, &state)
                || self.update_in_progress.load(Ordering::Acquire)
                || runtime.workspace_key != request.workspace_path
                || !ticket.review.counts().contains_key(&request.group)
            {
                return Err(CHANGED.into());
            }
            (ticket, runtime)
        };

        let host = Arc::clone(self);
        let removed = tokio::task::spawn_blocking(move || {
            ticket.owner.check_session(&runtime)?;
            if !ticket.directory.is_current() {
                return Err(CHANGED);
            }
            // The database may wait for a CLI writer. Never wait for the host
            // from inside that lock. Recheck and hold both through commit.
            runtime
                .repository
                .forget_approvals_if(
                    &runtime.workspace_key,
                    &ticket.review,
                    &request.group,
                    || {
                        // A writer may have kept SQLite busy since the first
                        // directory check. Verify the pinned identity once more
                        // before reserving the host for this commit.
                        if !ticket.directory.is_current() {
                            return None;
                        }
                        let state = host.inner.try_lock().ok()?;
                        let update = host.try_lock_update()?;
                        ticket
                            .owner
                            .current(&host, &state)
                            .then_some((state, update))
                    },
                )
                .map_err(|_| CHANGED)?
                .ok_or(CHANGED)
        })
        .await
        .map_err(|_| CHANGED)??;
        Ok(ResultCount { removed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bridge::test_support::RecordingSink,
        tests::{MockProvider, WorkspaceFixture},
    };
    use opencode_core::permission::{PermissionAction::Edit, PermissionEffect::Allow};

    async fn preview(host: &Arc<AppRuntime>, workspace: &str) -> Result<Uuid, String> {
        host.preview_project_approvals(Target {
            workspace_path: workspace.into(),
        })
        .await
        .map(|p| p.review_id)
    }

    async fn forget(
        host: &Arc<AppRuntime>,
        workspace: &str,
        id: Uuid,
        group: &str,
    ) -> Result<usize, String> {
        host.forget_project_approvals(Forget {
            workspace_path: workspace.into(),
            review_id: id,
            group: group.into(),
        })
        .await
        .map(|p| p.removed)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn project_approvals_reject_replay_stale_inventory_and_wrong_target() {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
        let runtime = host.require_runtime().await.unwrap();
        let workspace = runtime.workspace_key.as_str();
        let repo = &runtime.repository;
        repo.upsert_approval(workspace, Edit, "private", Allow)
            .unwrap();
        let review = || preview(&host, workspace);
        let revoke = |id| forget(&host, workspace, id, "edit");
        assert_eq!(preview(&host, "/other").await.unwrap_err(), CHANGED);
        let first = review().await.unwrap();
        let second = review().await.unwrap();
        assert_eq!(revoke(first).await.unwrap_err(), CHANGED);
        assert_eq!(
            forget(&host, workspace, second, "private")
                .await
                .unwrap_err(),
            CHANGED
        );
        assert_eq!(revoke(second).await.unwrap_err(), CHANGED);
        let id = review().await.unwrap();
        assert_eq!(
            forget(&host, "/other", id, "edit").await.unwrap_err(),
            CHANGED
        );
        assert!(revoke(id).await.is_err());

        let id = review().await.unwrap();
        repo.delete_approval(workspace, Edit, "private").unwrap();
        repo.upsert_approval(workspace, Edit, "changed", Allow)
            .unwrap();
        assert_eq!(revoke(id).await.unwrap_err(), CHANGED);
        assert_eq!(
            repo.approval_effect(workspace, Edit, "changed").unwrap(),
            Some(Allow)
        );
        let id = review().await.unwrap();
        let (one, two) = tokio::join!(revoke(id), revoke(id));
        assert!(matches!((one, two), (Ok(1), Err(_)) | (Err(_), Ok(1))));
        assert!(repo.list_approvals(workspace).unwrap().is_empty());
        host.shutdown().await;
        provider.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn project_approvals_require_current_chat_window_age_and_idle_hidden_work() {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
        let runtime = host.require_runtime().await.unwrap();
        let workspace = runtime.workspace_key.as_str();
        let repo = &runtime.repository;
        repo.upsert_approval(workspace, Edit, "keep", Allow)
            .unwrap();
        let review = || preview(&host, workspace);
        let revoke = |id| forget(&host, workspace, id, "edit");

        let ticket = review().await.unwrap();
        host.new_session().await.unwrap();
        assert_eq!(revoke(ticket).await.unwrap_err(), CHANGED);
        let ticket = review().await.unwrap();
        host.disconnect_aside();
        assert_eq!(revoke(ticket).await.unwrap_err(), CHANGED);
        for clock in [false, true] {
            let ticket = review().await.unwrap();
            {
                let mut state = host.inner.lock().await;
                let owner = &mut state.project_approvals.pending.as_mut().unwrap().owner;
                if clock {
                    owner.expires_at = Instant::now();
                } else {
                    owner.wall -= LIFETIME;
                }
            }
            assert_eq!(revoke(ticket).await.unwrap_err(), CHANGED);
        }

        let ticket = review().await.unwrap();
        let hidden = Uuid::new_v4();
        host.inner.lock().await.pending_turns.insert(hidden);
        assert_eq!(revoke(ticket).await.unwrap_err(), CHANGED);
        host.inner.lock().await.pending_turns.remove(&hidden);
        assert!(revoke(ticket).await.is_err());
        host.inner.lock().await.pending_new_session = true;
        assert_eq!(review().await.unwrap_err(), CHANGED);
        host.inner.lock().await.pending_new_session = false;
        let ticket = review().await.unwrap();
        let update = host.try_lock_update().unwrap();
        assert_eq!(revoke(ticket).await.unwrap_err(), CHANGED);
        assert!(review().await.is_err());
        drop(update);
        let ticket = review().await.unwrap();
        let session = host.inner.lock().await.session.as_ref().unwrap().id;
        repo.delete_session(session).unwrap();
        assert!(revoke(ticket).await.is_err());
        assert!(review().await.is_err());
        assert_eq!(
            repo.approval_effect(workspace, Edit, "keep").unwrap(),
            Some(Allow)
        );
        assert_eq!(provider.requests().len(), 0);
        host.shutdown().await;
        provider.shutdown().await;
    }
}
