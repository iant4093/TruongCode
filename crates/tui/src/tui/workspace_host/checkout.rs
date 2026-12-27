//! The visible form owns an immutable, pinned Git review. The ticket is
//! consumed before validation. No worker, provider turn or setup script is run.
#[path = "checkout/remove.rs"]
mod remove;
use super::*;
use crate::{
    tui::{
        checkout::{Form, Review, BLOCKED},
        palette::unsafe_character,
    },
    worktrees::{review_worktree_create, review_worktree_move, validate_worktree_name},
};
use opencode_core::{
    permission::engine::PermissionEngine, AgentMode, PermissionAction as Action, PermissionEffect,
};
use opencode_storage::repository::SqliteRepository;
use std::sync::Arc;

const REVIEW: &str = "Check the name, repository and committed HEAD. No changes made.";
const CREATE: &str = "Git could not verify this checkout. Check /worktrees before retrying.";
const OPEN: &str = "Worktree created, but it could not be opened. It was kept. Check /worktrees.";
const POLICY: &str = "This workspace does not permit creating that worktree.";

fn allowed(engine: &PermissionEngine, name: &str, destination: &str) -> bool {
    let allowed = |action, target: &str| engine.evaluate(action, target) != PermissionEffect::Deny;
    allowed(Action::Read, ".git/worktrees")
        && allowed(Action::Shell, "git worktree list")
        && allowed(Action::Read, destination)
        && allowed(Action::Edit, destination)
        && allowed(Action::Edit, &format!(".git/worktrees/{name}"))
        && allowed(Action::Edit, &format!(".git/refs/heads/truongcode/{name}"))
        && allowed(Action::Shell, "git worktree add")
        && allowed(Action::Shell, &format!("git worktree add {name}"))
}

pub(super) fn check_shells(repo: &SqliteRepository, workspace: &str) -> Result<()> {
    let rows = repo
        .list_sessions_for_workspace(workspace, None)
        .map_err(|_| STORAGE)?;
    if rows.iter().any(|row| {
        BackgroundShells::global().list(row.id).iter().any(|entry| {
            entry.workspace_root() == Path::new(workspace) && entry.status().is_running()
        })
    }) {
        return Err(JOBS);
    }
    Ok(())
}

fn unused(repo: &SqliteRepository, destination: &str) -> bool {
    repo.list_sessions_for_workspace(destination, Some(1))
        .is_ok_and(|rows| rows.is_empty())
}

impl Host {
    fn checkout_owner(&self, session: Uuid) -> Result<SessionRecord> {
        let source = self.check_workspace_owner(session)?;
        if !self.state.can_create_checkout()
            || self.active_agent.is_some()
            || self.active_clipboard.is_some()
            || self.active_excerpt.is_some()
            || self
                .runtime
                .repository
                .get_session_agent(session)
                .map_err(|_| STORAGE)?
                .is_some()
            || self.state.model_id != source.model_id
        {
            return Err(BLOCKED);
        }
        check_shells(&self.runtime.repository, &source.workspace_path)?;
        Ok(source)
    }

    fn check_checkout(&self, review: &Review) -> Result<()> {
        let plan = &review.plan;
        if self.checkout_owner(review.source.id)? != review.source
            || self.runtime.loaded.paths.data_dir != review.data
            || self
                .workspaces
                .parked
                .contains_key(Path::new(plan.destination()))
            || !unused(&self.runtime.repository, plan.destination())
        {
            return Err(STALE);
        }
        if !allowed(
            &self.runtime.permission_engine,
            plan.name(),
            plan.destination(),
        ) {
            return Err(POLICY);
        }
        let fields = [
            review.source.workspace_path.as_str(),
            &review.source_branch,
            plan.name(),
            plan.repo_root(),
            plan.branch(),
            plan.destination(),
            plan.head(),
        ];
        if fields
            .iter()
            .any(|text| text.len() > 4096 || text.chars().any(unsafe_character))
            || !self.runtime.can_forward_verbatim(&fields.join("\n"))
        {
            return Err(REVIEW);
        }
        Ok(())
    }

    pub(super) async fn checkout_action(&mut self, session: Uuid, ticket: Uuid) -> Result<()> {
        let Overlay::Workspaces(menu) = &self.state.overlay else {
            return Err(STALE);
        };
        if menu.session != session
            || menu.list != WorkspaceList::Worktrees
            || menu.review.is_some()
            || menu.checkout.as_ref().and_then(|form| form.ticket) != Some(ticket)
        {
            return Err(STALE);
        }
        let Overlay::Workspaces(mut menu) =
            std::mem::replace(&mut self.state.overlay, Overlay::None)
        else {
            return Err(STALE);
        };
        let mut form = menu.checkout.take().ok_or(STALE)?;
        form.ticket = None;
        let result = self.advance_checkout(&menu, &mut form).await;
        match result {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(message)
                if form.stage.is_some()
                    && self.session_id == session
                    && self.state.session_id == Some(session)
                    && self.state.overlay.is_none()
                    && self.state.can_create_checkout()
                    && self.workspace_identity_matches() =>
            {
                form.review = None;
                form.error = Some(message);
            }
            Err(message) => return Err(message),
        }
        form.disarm();
        menu.checkout = Some(form);
        self.state.overlay = Overlay::Workspaces(menu);
        Ok(())
    }

    async fn advance_checkout(&mut self, menu: &WorkspaceMenu, form: &mut Form) -> Result<bool> {
        let source = self.checkout_owner(menu.session)?;
        let current = menu
            .rows
            .iter()
            .find(|row| row.current)
            .ok_or("Open the Git checkout root to create a worktree.")?;
        let repo = current.target.repository.as_ref().ok_or(STALE)?;
        if current.target.path != self.runtime.workspace_root
            || Some(current.target.identity) != self.workspaces.current
        {
            return Err(STALE);
        }
        if form.removal.is_some() {
            return self.advance_removal(menu, form, source, repo).await;
        }
        // Only plain text that is safe to carry between projects may
        // enter the next composer. It will still require a separate send.
        let draft = form.stage.as_ref().map(|stage| &stage.text);
        if let Some(text) = draft {
            if text.trim().is_empty()
                || text.len() > 8192
                || !crate::tui::fork_picker::editable_text(text)
                || !self.runtime.can_forward_verbatim(text)
            {
                return Err("Check this draft. Only plain text without protected values can move.");
            }
        }
        if let Some(review) = form.review.take() {
            if review.draft.as_ref() != draft
                || !form.visible
                || form.name != review.plan.name()
                || repo != review.plan.repo_root()
                || review.source != source
            {
                return Err(STALE);
            }
            self.commit_checkout(Arc::try_unwrap(review).map_err(|_| STALE)?)
                .await?;
            return Ok(true);
        }
        let name = if form.name.is_empty() {
            format!("work-{}", &Uuid::new_v4().simple().to_string()[..12])
        } else {
            form.name.clone()
        };
        match self.preview_checkout(name, source, repo).await {
            Ok(mut review) => {
                review.draft = draft.cloned();
                form.name = review.plan.name().to_owned();
                form.review = Some(Arc::new(review));
                form.error = None;
            }
            Err(error) => form.error = Some(error),
        }
        Ok(false)
    }

    async fn preview_checkout(
        &self,
        name: String,
        source: SessionRecord,
        repo: &str,
    ) -> Result<Review> {
        if validate_worktree_name(&name).is_err() || !self.runtime.can_forward_verbatim(&name) {
            return Err(REVIEW);
        }
        let active = self.runtime.workspace_root.clone();
        let data = self.runtime.loaded.paths.data_dir.clone();
        let engine = &self.runtime.permission_engine;
        if engine.evaluate(Action::Shell, "git worktree list") == PermissionEffect::Deny
            || engine.evaluate(Action::Read, ".git/worktrees") == PermissionEffect::Deny
        {
            return Err(POLICY);
        }
        let plan =
            tokio::task::spawn_blocking(move || review_worktree_create(&active, &data, &name))
                .await
                .map_err(|_| REVIEW)?
                .map_err(|_| REVIEW)?;
        let inventory = self.worktree_inventory().await?;
        let origin = inventory
            .worktrees
            .into_iter()
            .find(|row| row.is_current && !row.prunable)
            .ok_or(STALE)?;
        if origin.path != source.workspace_path
            || origin.head.as_deref() != Some(plan.head())
            || inventory.repo_root != repo
            || plan.repo_root() != repo
        {
            return Err(STALE);
        }
        let review = Review {
            plan,
            draft: None,
            source,
            source_branch: origin.branch.unwrap_or_else(|| "detached HEAD".to_owned()),
            data: self.runtime.loaded.paths.data_dir.clone(),
        };
        self.check_checkout(&review)?;
        Ok(review)
    }

    async fn commit_checkout(&mut self, review: Review) -> Result<()> {
        self.check_checkout(&review)?;
        let Review {
            plan,
            source,
            data,
            draft,
            ..
        } = review;
        let original = source.id;
        let name = plan.name().to_owned();
        let destination = plan.destination().to_owned();
        let repo = self.runtime.repository.clone();
        let engine = Arc::clone(&self.runtime.permission_engine);
        let runner = self.runner.clone();
        let _claim = BackgroundShells::global()
            .claim_workdir(Path::new(&destination))
            .ok_or(STALE)?;
        let pin = tokio::task::spawn_blocking(move || {
            let entry = plan
                .create(|| {
                    runner.mode() == AgentMode::Build
                        && allowed(&engine, &name, &destination)
                        && unused(&repo, &destination)
                        && repo
                            .get_session(source.id)
                            .is_ok_and(|row| row.as_ref() == Some(&source))
                        && matches!(repo.get_session_agent(source.id), Ok(None))
                        && check_shells(&repo, &source.workspace_path).is_ok()
                })
                .map_err(|_| CREATE)?;
            // Confirm the new Git metadata still maps to the reviewed checkout.
            // Keep its directories pinned during the ordinary workspace switch.
            let pin = review_worktree_move(Path::new(&source.workspace_path), &data, &name)
                .map_err(|_| OPEN)?;
            if pin.entry() != &entry || pin.destination() != destination {
                return Err(OPEN);
            }
            Ok(pin)
        })
        .await
        .map_err(|_| CREATE)??;
        let path = PathBuf::from(pin.destination());
        if self
            .runtime
            .repository
            .worktree_has_sessions(&path)
            .map_err(|_| OPEN)?
        {
            return Err(OPEN);
        }
        let target = WorkspaceTarget {
            identity: directory_id(&path).map_err(|_| OPEN)?,
            path,
            session: None,
            repository: Some(pin.repo_root().to_owned()),
            chat: None,
            project: None,
        };
        self.replace_workspace_checked(target, false, Some(&pin))
            .await
            .map_err(|error| match error {
                CONFIG => "Worktree created, but its configuration could not load. It was kept. Check /worktrees.",
                STALE => "Worktree changed before it could open. It was kept. Check /worktrees.",
                _ => OPEN,
            })?;
        let notice = if let Some(text) = draft {
            if self.session_id == original
                || !self.state.can_create_checkout()
                || self.runtime.workspace_root != Path::new(pin.destination())
                || !self.runtime.can_forward_verbatim(&text)
            {
                return Err(
                    "Worktree opened. Its chat could not accept the draft. Nothing was sent.",
                );
            }
            self.state.composer.insert_paste(&text);
            "Worktree opened. Check the draft and model before sending."
        } else {
            "Worktree created and opened in a new chat."
        };
        self.state.push_notice(NoticeKind::Success, notice);
        Ok(())
    }
}
