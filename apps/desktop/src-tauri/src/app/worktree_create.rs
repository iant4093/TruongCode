//! A create review is independent of the Open action. The first checkout
//! still needs a review even when there is nothing else to switch to.
use super::{
    run_worktree_task,
    worktree_open::{Owner, MAX_AGE},
    AppRuntime, Inner,
};
use crate::worktrees::{CheckoutChoices, WorktreeCreateResult};
use std::time::Instant;
use uuid::Uuid;

const CHANGED: &str = "The workspace changed. Refresh worktrees and try again.";
const EXPIRED: &str =
    "Review the base commit and startup script again before creating this worktree.";

#[derive(serde::Serialize)]
pub(super) struct Preview {
    id: Uuid,
    head: String,
    branches: Vec<(String, String)>,
    startup: String,
}

pub(super) struct Review {
    id: Uuid,
    expires: Instant,
    owner: Owner,
    choices: CheckoutChoices,
}

impl Review {
    pub(super) fn current(&self, state: &Inner) -> bool {
        Instant::now() < self.expires && self.owner.current(state)
    }

    fn preview(&self) -> Preview {
        Preview {
            id: self.id,
            head: self.choices.head().into(),
            branches: self.choices.branches().to_vec(),
            startup: self.choices.startup().into(),
        }
    }
}

pub(super) fn register(
    state: &mut Inner,
    previous: Option<Review>,
    owner: Owner,
    choices: CheckoutChoices,
) -> Option<Preview> {
    if state.transitioning
        || state.display_switching
        || !owner.current(state)
        || state.check_local_root(state.runtime.as_ref()?).is_err()
    {
        return None;
    }
    let review = previous
        .filter(|r| r.current(state) && r.choices == choices)
        .unwrap_or_else(|| Review {
            id: Uuid::new_v4(),
            expires: Instant::now() + MAX_AGE,
            owner,
            choices,
        });
    let preview = review.preview();
    state.worktree_creation = Some(review);
    Some(preview)
}

impl AppRuntime {
    /// Fixture convenience uses the same one-use approval as the frontend.
    #[cfg(test)]
    pub async fn create_worktree(
        &self,
        name: &str,
        base: Option<&str>,
    ) -> Result<WorktreeCreateResult, String> {
        let runtime = self.require_runtime().await?;
        let preview = self.reviewed_worktrees().await?.creation.ok_or(EXPIRED)?;
        let commit = preview
            .branches
            .iter()
            .find(|(branch, _)| base == Some(branch.as_str()))
            .map_or(preview.head.as_str(), |(_, id)| id.as_str());
        self.create_worktree_for_workspace(
            &runtime.workspace_key,
            name,
            base,
            preview.id,
            commit,
            || true,
        )
        .await
    }

    /// Authorize one checkout without holding the application lock while
    /// running Git or the startup script. A different picker invalidates the
    /// operation even when the workspace text happens to be unchanged.
    pub(crate) async fn create_worktree_for_workspace(
        &self,
        workspace: &str,
        name: &str,
        base: Option<&str>,
        id: Uuid,
        commit: &str,
        visible: impl Fn() -> bool + Send + 'static,
    ) -> Result<WorktreeCreateResult, String> {
        if !visible() {
            return Err(EXPIRED.into());
        }
        let (review, runtime, request) = {
            let mut state = self.inner.lock().await;
            let runtime = state.open_in_runtime(workspace).cloned().ok_or(CHANGED)?;
            if state.worktree_creation.as_ref().is_none_or(|r| r.id != id) {
                return Err(EXPIRED.into());
            }
            let review = state.worktree_creation.take().ok_or(EXPIRED)?;
            if !review.current(&state) || state.check_local_root(&runtime).is_err() {
                return Err(EXPIRED.into());
            }
            (review, runtime, state.tree_inventory_request)
        };
        let inner = self.inner.clone();
        let display = runtime.clone();
        let name = name.to_owned();
        let base = base.map(str::to_owned);
        let commit = commit.to_owned();
        let result = run_worktree_task(move || {
            let Review {
                choices,
                owner,
                expires,
                ..
            } = review;
            choices.create(&name, base.as_deref(), &commit, || {
                if !visible() || !owner.stored(&display) {
                    return false;
                }
                let state = inner.blocking_lock();
                Instant::now() < expires
                    && state.tree_inventory_request == request
                    && !state.transitioning
                    && !state.display_switching
                    && owner.current(&state)
                    && state.check_local_root(&display).is_ok()
            })
        })
        .await?;
        self.remember_worktrees(&runtime, std::slice::from_ref(&result.worktree), false)
            .await;
        Ok(result)
    }

    #[cfg(test)]
    pub(crate) async fn expire_creation_review(&self) {
        if let Some(review) = self.inner.lock().await.worktree_creation.as_mut() {
            review.expires = Instant::now();
        }
    }
}
