//! The picker never accepts a path typed into the filter. Git resolves the
//! entire managed identity a second time from the leaf name before removal.
use super::super::projects::Access;
use super::*;
use crate::{
    tui::checkout::remove::{Changes, Review as Removal},
    worktrees::{
        checked_user_directory, review_worktree_remove, worktree_base_dir, WorktreeAccess,
        WorktreeError,
    },
};

const REFUSED: &str = "Select a clean, unused managed worktree. This checkout cannot be removed.";
const CHANGED: &str =
    "Worktree removal stopped. Check the worktree and its contents before retrying.";

impl Host {
    pub(super) async fn advance_removal(
        &mut self,
        menu: &WorkspaceMenu,
        form: &mut Form,
        source: SessionRecord,
        repo: &str,
    ) -> Result<bool> {
        let prompt = form.removal.as_mut().ok_or(STALE)?;
        let target = &prompt.row.target;
        let root = &target.path;
        let active = &self.runtime.workspace_root;
        let data =
            checked_user_directory(&self.runtime.loaded.paths.data_dir).map_err(|_| REFUSED)?;
        let name = root.file_name().and_then(|s| s.to_str()).ok_or(REFUSED)?;
        let destination = normalize_path(root);
        let operation = WorktreeAccess::Remove {
            name,
            destination: &destination,
        };
        if menu.selection() != Some(&prompt.row)
            || prompt.row.current
            || menu.projects.is_some()
            || form.stage.is_some()
            || form.review.is_some()
            || menu.filter_rejected
            || target.repository.as_deref() != Some(repo)
            || root == active
            || active.starts_with(root)
            || validate_worktree_name(name).is_err()
            || worktree_base_dir(&data, Path::new(repo)).join(name) != *root
            || directory_id(root)? != target.identity
            || !operation.permitted(&self.runtime.permission_engine)
            || self.workspaces.parked.contains_key(root)
            || !unused(&self.runtime.repository, &destination)
            || self
                .runtime
                .repository
                .worktree_has_sessions(root)
                .map_err(|_| STORAGE)?
            || !self.runtime.can_forward_verbatim(&destination)
        {
            return Err(REFUSED);
        }
        let mut access = Access::for_removal(self, target, name).ok_or(REFUSED)?;
        let previous = prompt.changes.take();
        if previous.as_ref().is_some_and(|last| {
            !form.visible
                || form.error.is_some()
                || prompt.review.is_some()
                || last.source != source
                || last.epoch != self.state.transcript_epoch
        }) {
            return Err(STALE);
        }
        if let Some(review) = prompt.review.take() {
            if !form.visible
                || form.error.is_some()
                || review.source != source
                || review.epoch != self.state.transcript_epoch
                || review.plan.destination() != destination
                || review.plan.repo_root() != repo
                || review.plan.entry().name != name
            {
                return Err(STALE);
            }
            let plan = Arc::try_unwrap(review).map_err(|_| STALE)?.plan;
            let repository = self.runtime.repository.clone();
            let engine = self.runtime.permission_engine.clone();
            let runner = self.runner.clone();
            let lease = Arc::downgrade(&self.checkout_owner);
            let name = name.to_owned();
            tokio::task::spawn_blocking(move || {
                let current = || {
                    lease.strong_count() > 0
                        && !runner.is_cancelled()
                        && runner.mode() == AgentMode::Build
                };
                plan.remove(
                    &repository,
                    || {
                        current()
                            && access.current()
                            && WorktreeAccess::Remove {
                                name: &name,
                                destination: &destination,
                            }
                            .permitted(&engine)
                            && repository
                                .get_session(source.id)
                                .is_ok_and(|s| s.as_ref() == Some(&source))
                            && matches!(repository.get_session_agent(source.id), Ok(None))
                            && check_shells(&repository, &source.workspace_path).is_ok()
                    },
                    current,
                )
            })
            .await
            .map_err(|_| CHANGED)?
            .map_err(|_| CHANGED)?;
            self.state.push_notice(
                NoticeKind::Success,
                "Worktree removed. Its branch and commits were kept.",
            );
            return Ok(true);
        }
        let active = active.clone();
        let candidate = name.to_owned();
        let (review, names) = tokio::task::spawn_blocking(move || {
            match review_worktree_remove(&active, &data, &candidate) {
                Ok(plan) => Ok((Some(plan), Vec::new())),
                Err(WorktreeError::DirtyWorktree) => {
                    let examples = review_worktree_move(&active, &data, &candidate)
                        .and_then(|pin| pin.change_examples())
                        .unwrap_or_default();
                    Ok((None, examples))
                }
                Err(_) => Err(REFUSED),
            }
        })
        .await
        .map_err(|_| REFUSED)??;
        if self.checkout_owner(menu.session)? != source
            || !access.current()
            || directory_id(root)? != target.identity
        {
            return Err(STALE);
        }
        if let Some(plan) = review {
            if plan.repo_root() != repo
                || plan.destination() != destination
                || plan.entry().name != name
                || !self.runtime.can_forward_verbatim(&plan.entry().branch)
            {
                return Err(REFUSED);
            }
            prompt.review = Some(Arc::new(Removal {
                plan,
                source,
                epoch: self.state.transcript_epoch,
            }));
        } else {
            prompt.changes = Some(Box::new(Changes {
                source,
                epoch: self.state.transcript_epoch,
                rechecked: previous.is_some(),
                examples: names
                    .into_iter()
                    .filter(|name| access.show_change(root, name))
                    .take(5)
                    .collect(),
            }));
        }
        Ok(false)
    }
}
