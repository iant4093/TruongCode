//! A move changes the selected conversation's project. The destination gets
//! a fresh runtime, while all parked input and access choices stay local.
use super::*;
use crate::tui::workspace::MoveReview;
use crate::worktrees::{ReviewedWorktreeMove, WorkspaceDirectory};
use std::sync::Arc;

const DRAFT: &str = "Stash or clear drafts and finish queued prompts before moving this chat.";
const MODIFIED: &str = "The chat, its workers or its undo history changed. Review the move again.";

impl Host {
    pub(super) async fn review_move(
        &mut self,
        session: Uuid,
        destination: WorkspaceTarget,
    ) -> Result<()> {
        self.review_selected_move(session, destination, None).await
    }

    pub(in crate::tui::app) async fn propose_current_move(
        &mut self,
        session: Uuid,
        proposal: Arc<ReviewedWorktreeMove>,
    ) -> Result<()> {
        self.check_workspace_owner(session)?;
        let destination = self
            .workspace_rows(&WorkspaceList::Move)
            .await?
            .into_iter()
            .map(|row| row.target)
            .find(|target| {
                target.repository.as_deref() == Some(proposal.repo_root())
                    && target.path == Path::new(proposal.destination())
            })
            .ok_or(STALE)?;
        self.review_selected_move(session, destination, Some(proposal))
            .await
    }

    async fn verify_proposal(&self, proposal: &Arc<ReviewedWorktreeMove>) -> Result<()> {
        let target = Arc::clone(proposal);
        tokio::task::spawn_blocking(move || target.recheck())
            .await
            .map_err(|_| STALE)?
            .map_err(|_| STALE)?;
        let runtime = &self.runtime;
        let config =
            opencode_integrations::config::load_config(&runtime.loaded.paths).map_err(|_| STALE)?;
        if !config.terminal_session_control
            || !runtime.loaded.config.terminal_session_control
            || self.active_agent.is_some()
            || self.options.auto_approve
            || !self.live_tabs.is_empty()
            || config.permissions != runtime.loaded.config.permissions
            || !proposal.permitted(&runtime.permission_engine)
            || !proposal.is_current()
        {
            return Err(STALE);
        }
        Ok(())
    }

    async fn review_selected_move(
        &mut self,
        session: Uuid,
        destination: WorkspaceTarget,
        proposal: Option<Arc<ReviewedWorktreeMove>>,
    ) -> Result<()> {
        let selected = self.check_workspace_owner(session)?;
        if let Some(proposal) = &proposal {
            self.verify_proposal(proposal).await?;
        }
        if destination.path == self.runtime.workspace_root
            || (destination.session.is_none() && destination.repository.is_none())
            || destination
                .path
                .to_str()
                .is_none_or(|s| s.chars().any(char::is_control))
        {
            return Err(STALE);
        }
        let pin = WorkspaceDirectory::open(&destination.path).map_err(|_| STALE)?;
        self.validate_target(&destination).await?;
        let family = self
            .runtime
            .repository
            .review_session_move(session)
            .map_err(|_| STORAGE)?;
        if family.root() != &selected
            || !pin.is_current()
            || (proposal.is_some() && !family.is_independent())
        {
            return Err(STALE);
        }
        if family
            .sessions()
            .any(|row| self.state.tab_has_draft(row.id))
        {
            return Err(DRAFT);
        }
        let review = MoveReview {
            visible: false,
            proposal,
            family,
            destination,
            directory: Arc::new(pin),
        };
        let mut menu = WorkspaceMenu::new(session, WorkspaceList::Move, vec![], "", None);
        menu.review = Some(Box::new(review));
        self.state.overlay = Overlay::Workspaces(menu);
        Ok(())
    }

    async fn check_review(&self, session: Uuid, review: &MoveReview) -> Result<()> {
        let source = self.check_workspace_owner(session)?;
        if !review.visible
            || source != *review.family.root()
            || review
                .family
                .sessions()
                .any(|row| self.state.tab_has_draft(row.id))
        {
            return Err(MODIFIED);
        }
        self.validate_target(&review.destination).await?;
        if let Some(proposal) = &review.proposal {
            self.verify_proposal(proposal).await?;
        }
        if !review.directory.is_current()
            || self
                .runtime
                .repository
                .get_session_agent(session)
                .map_err(|_| STORAGE)?
                != self.active_agent
        {
            return Err(STALE);
        }
        Ok(())
    }

    pub(super) async fn commit_move(&mut self, session: Uuid, review: MoveReview) -> Result<()> {
        self.check_review(session, &review).await?;
        let source = self.workspaces.current.ok_or(STALE)?;
        let target = &review.destination;
        let mut options = self.options.clone();
        options.auto_approve = false;
        options.workspace_root = target.path.clone();
        options.mode = review.family.root().mode;
        options.model = Some(self.runtime.model.id.clone());
        options.paths = Some(project_paths(&self.runtime.loaded.paths, &target.path));
        let build = options
            .runtime_options()
            .with_repository(self.runtime.repository.clone());
        let mut runtime = Runtime::build(build).await.map_err(|_| CONFIG)?;
        let lsp = runtime.lsp.clone();
        let mcp = runtime.mcp.clone();
        let prepared = async {
            if runtime.workspace_root != target.path || runtime.model.id != self.runtime.model.id {
                return Err(STALE);
            }
            if let Some(name) = self.active_agent.as_deref() {
                if runtime.custom_primary_agent(name).is_none()
                    || runtime.effective_model_for_agent(name).id != self.runner.config().model.id
                {
                    return Err(
                        "The destination does not have the selected primary agent and model.",
                    );
                }
            }
            if let Some(saved) = self.workspaces.parked.get(&target.path) {
                runtime.snapshot_history = saved.history.clone();
            }
            let mut selected = review.family.root().clone();
            selected.workspace_path = runtime.workspace_key.clone();
            // Preparing an existing session must not create a chat, persist a
            // selection, execute a repository startup script, or send a prompt.
            let next = Host::open(
                runtime,
                options,
                Some(selected.clone()),
                self.active_agent.clone(),
            )
            .map_err(|_| STORAGE)?;
            self.check_review(session, &review).await?;
            let outcome = self
                .runtime
                .repository
                .move_session_if_current_and(&review.family, &selected.workspace_path, || {
                    review.directory.is_current()
                        && review.proposal.as_ref().is_none_or(|to| to.is_current())
                })
                .map_err(|_| MODIFIED)?;
            Ok((next, outcome))
        }
        .await;
        let (mut next, moved) = match prepared {
            Ok(value) => value,
            Err(error) => {
                mcp.shutdown().await;
                lsp.shutdown().await;
                return Err(error);
            }
        };
        next.job_seq = self.job_seq;
        next.workspaces.parked = std::mem::take(&mut self.workspaces.parked);
        if let Some(mut saved) = next.workspaces.parked.remove(&target.path) {
            next.state.swap_workspace_input(&mut saved.input);
            next.state.park_tab_input(saved.session, 0);
        }
        // A prior visit to either project must never resurrect an old draft,
        // queue, or undo point for a session which changed projects.
        self.state.leave_tab();
        for id in &moved.moved_session_ids {
            self.runtime
                .snapshot_history
                .clear_session(&self.runtime.snapshot_manager, *id);
            next.runtime
                .snapshot_history
                .clear_session(&next.runtime.snapshot_manager, *id);
            self.state.tabs.forget(*id);
            self.state.followups.forget(*id);
            next.state.tabs.forget(*id);
            next.state.followups.forget(*id);
        }
        next.state.enter_tab(&moved.session);
        let mut input = WorkspaceInput::default();
        self.state.swap_workspace_input(&mut input);
        next.workspaces.parked.insert(
            self.runtime.workspace_root.clone(),
            Parked {
                directory: source,
                session: None,
                model: self.runtime.model.id.clone(),
                input,
                history: self.runtime.snapshot_history.clone(),
            },
        );
        next.state.view = self.state.view;
        next.state.suppress_repeat = true;
        next.state.push_notice(
            NoticeKind::Success,
            "Chat moved. The destination's settings apply. Files stayed in the original project.",
        );
        if next
            .runtime
            .mcp_outcomes
            .iter()
            .any(|outcome| matches!(outcome, McpServerOutcome::Failed { .. }))
        {
            next.state.push_notice(
                NoticeKind::Warning,
                "Some MCP servers could not connect. Check global MCP settings.",
            );
        }
        let retired = std::mem::replace(self, next);
        retired.runtime.shutdown().await;
        Ok(())
    }
}
