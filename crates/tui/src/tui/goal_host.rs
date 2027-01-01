//! Bind each gesture and its reviewed revision to the actual foreground runner.
use std::sync::{Arc, OnceLock};

use opencode_core::{
    agent::AuxiliaryKind, permission::engine::PermissionMode, AgentEvent, MessagePart,
};
use uuid::Uuid;

use super::{BackgroundShells, Host, NoticeKind, Overlay, SessionRecord, TurnSource};
use crate::{
    runtime::goal::{ApprovedGoal, GoalReview, GoalStatus},
    tui::goal::{command, Action, Badge, Menu, Phase, Run, Saved, DIRECT, IDLE, STALE},
};

type Result<T> = std::result::Result<T, &'static str>;

// Read only on session entry, never from the render loop. Do not keep
// the saved objective or reason in the footer, even when safe to show.
pub(super) fn saved(runtime: &crate::runtime::Runtime, owner: &SessionRecord) -> Option<Saved> {
    if owner.parent_id.is_some() || owner.workspace_path != runtime.workspace_key {
        return None;
    }
    runtime
        .repository
        .session_goal(owner)
        .ok()
        .flatten()
        .map(|goal| Saved {
            session: owner.id,
            revision: goal.revision,
            complete: goal.complete,
        })
}

impl Host {
    fn goal_owner(&self, menu: &Menu) -> Result<SessionRecord> {
        let row = self.prompt_owner(menu.session).ok_or(STALE)?;
        let agent = self.state.active_agent_label();
        let config = self.runner.config();
        let model = &config.model;
        let provider = self
            .runtime
            .custom_primary_agent(agent)
            .map_or(&self.runtime.provider, |custom| &custom.provider);
        if self.active_agent.is_none() && !self.tab_owner_matches(&row)
            || self.active_agent != menu.agent
            || self
                .runtime
                .repository
                .get_session_agent(row.id)
                .map_err(|_| STALE)?
                != menu.agent
            || row.mode != self.state.mode
            || self.runner.mode() != self.state.mode
            || row.model_id != self.runtime.model.id
            || self.state.model_id != row.model_id
            || self.state.displayed_model() != model.id
            || !self
                .state
                .agents
                .iter()
                .any(|row| row.primary && row.id == agent && row.model == model.id)
            || self.runtime.exact_primary_model(agent) != Some(model)
            || model.retired_replacement.is_some()
            || !Arc::ptr_eq(&config.provider, provider)
            || !self
                .state
                .tabs
                .find(row.id)
                .is_some_and(|tab| tab.owns(&row))
            || self.options.auto_approve
            || self.runtime.permission_engine.mode() != PermissionMode::Interactive
            || self.active_job != menu.active
            || self.active_clipboard.is_some()
            || !self.live_tabs.is_empty()
            || self.state.has_files()
        {
            return Err(STALE);
        }
        if menu.active.is_none() {
            if !self
                .runtime
                .allows_interactive_auxiliary(agent, model, AuxiliaryKind::Goal)
            {
                return Err("The current permissions block goal checks for this agent.");
            }
            let shells = BackgroundShells::global();
            if shells.pending_notice_count(row.id) != 0
                || shells
                    .list(row.id)
                    .iter()
                    .any(|entry| entry.completion().is_none())
            {
                return Err(IDLE);
            }
        }
        if menu.agent.is_some()
            && !crate::runtime::aside::Guard::new(&self.runtime, &self.secret_store)?
                .automatic(agent)
        {
            return Err(STALE);
        }
        Ok(row)
    }

    pub(super) fn goal_action(&mut self, ticket: Uuid) {
        let Some(menu) = self.state.displayed_goal() else {
            if matches!(self.state.overlay, Overlay::Goal(_)) {
                self.state.close_overlay();
            }
            return;
        };
        if menu.pending.is_none_or(|(id, _)| id != ticket) {
            return;
        }
        let Overlay::Goal(mut menu) = std::mem::replace(&mut self.state.overlay, Overlay::None)
        else {
            return;
        };
        let Some((_, action)) = menu.pending.take() else {
            return;
        };
        self.state.suppress_repeat = true;
        match self.dispatch_goal(&mut menu, action) {
            Ok(true) => {
                menu.invalidate();
                self.state.overlay = Overlay::Goal(menu);
            }
            Ok(false) => {}
            Err(reason) => self.state.push_notice(NoticeKind::Warning, reason),
        }
    }

    // Return true only when a fresh, unarmed page should replace the old one.
    fn dispatch_goal(&mut self, menu: &mut Menu, action: Action) -> Result<bool> {
        let confirming = action == Action::Confirm;
        if confirming && !(menu.paint.visible && menu.paint.complete) {
            return Err(STALE);
        }
        if !confirming
            && menu.active.is_none()
            && (self.runner.is_cancelled() || self.mcp_runner_stale())
        {
            self.rebuild_runner();
        }
        let owner = self.goal_owner(menu)?;
        if action == Action::Pause {
            if !self.state.goal_active() || menu.active.is_none() {
                return Err("There is no running goal in this chat.");
            }
            self.state.consume_goal_slash(menu.source);
            self.state.cancelling = true;
            self.cancel_turn();
            return Ok(false);
        }
        if menu.active.is_some() && !matches!(action, Action::Open | Action::Inspect(_)) {
            return Err("Pause the running goal first.");
        }
        if confirming {
            match std::mem::replace(&mut menu.phase, Phase::Status) {
                Phase::Clear => {
                    menu.status.as_ref().ok_or(STALE)?.clear(
                        &self.runtime,
                        &self.secret_store,
                        &owner,
                    )?;
                    self.state.saved_goal = None;
                    self.state.consume_goal_slash(menu.source);
                    self.state.push_notice(
                        NoticeKind::Info,
                        "Goal cleared. The chat history is unchanged.",
                    );
                }
                Phase::Review(review, _) if !self.mcp_runner_stale() => {
                    let review = Arc::try_unwrap(review).map_err(|_| STALE)?;
                    let approved =
                        review.approve(&self.runtime, &self.secret_store, &owner, &self.runner)?;
                    self.start_goal(approved, menu.source);
                }
                _ => return Err(STALE),
            }
            return Ok(false);
        }

        let status = GoalStatus::read(&self.runtime, &self.secret_store, &owner)?.filter(|saved| {
            self.state
                .goal_run
                .as_ref()
                .is_none_or(|run| saved.objective == *run.objective)
        });
        if menu.active.is_none() {
            self.state.saved_goal = status.as_ref().map(|goal| Saved {
                session: owner.id,
                revision: goal.revision,
                complete: goal.complete,
            });
        }
        if menu.status.is_some() && menu.status != status {
            return Err(STALE);
        }
        menu.status = status;
        menu.phase = match action {
            Action::Open if menu.status.is_none() && menu.active.is_none() => Phase::Edit,
            Action::Open => Phase::Status,
            // A stale footer must never open an editor or another goal.
            Action::Inspect(Badge::Saved(saved))
                if menu.active.is_none() && self.state.saved_goal == Some(saved) =>
            {
                Phase::Status
            }
            Action::Inspect(Badge::Running(job)) if menu.active == Some(job) => Phase::Status,
            Action::Inspect(_) => return Err(STALE),
            Action::Clear if menu.status.is_some() => Phase::Clear,
            Action::Clear => return Err("This chat has no saved goal to clear."),
            Action::Review | Action::Resume => {
                let resume = action == Action::Resume;
                let objective = (!resume).then_some(menu.text.as_str());
                let review = GoalReview::prepare(
                    &self.runtime,
                    &self.secret_store,
                    &owner,
                    &self.runner,
                    objective,
                )?;
                if command(review.objective()) {
                    return Err(DIRECT);
                }
                Phase::Review(Arc::new(review), resume)
            }
            Action::Pause | Action::Confirm => return Err(STALE),
        };
        Ok(true)
    }

    fn start_goal(&mut self, approved: ApprovedGoal, source: Option<Uuid>) {
        let session = self.session_id;
        let objective = zeroize::Zeroizing::new(approved.objective().to_owned());
        let committed = Arc::new(OnceLock::new());
        let receipt = committed.clone();
        let events = self.runtime.events.clone();
        let history = self.runtime.snapshot_history.clone();
        let manager = self.runtime.snapshot_manager.clone();
        let workspace_path = self.runtime.workspace_key.clone();
        // Display exactly the persisted prompt, including on resume. Until
        // the transaction succeeds the user's slash draft and redo survive.
        let approved = approved.on_commit(move |message| {
            let [MessagePart::Text { text }] = message.parts.as_slice() else {
                return;
            };
            if receipt.set(message.id).is_err() {
                return;
            }
            history.invalidate_redo(&manager, session);
            events.publish(AgentEvent::ExternalPrompt {
                session_id: session,
                message_id: message.id,
                workspace_path,
                text: text.clone(),
            });
        });
        self.state.on_submission();
        self.state.stream_assistant = None;
        self.state.stream_reasoning = None;
        self.start_turn(String::new(), TurnSource::Goal(Box::new(approved)));
        self.state.goal_run = Some(Box::new(Run {
            objective,
            session,
            job: self.job_seq,
            source,
            committed,
        }));
    }

    pub(super) fn finish_goal(&mut self, job: u64) {
        if !self
            .state
            .goal_run
            .as_ref()
            .is_some_and(|run| run.job == job && run.session == self.session_id)
        {
            return;
        }
        self.state.goal_receipt();
        let Some(run) = self.state.goal_run.take() else {
            return;
        };
        if matches!(self.state.overlay, Overlay::Goal(_)) {
            self.state.close_overlay();
        }
        let status = self.prompt_owner(self.session_id).and_then(|owner| {
            GoalStatus::for_display(&self.runtime, &self.secret_store, &owner)
                .ok()
                .flatten()
        });
        self.state.saved_goal = status.as_ref().map(|goal| Saved {
            session: self.session_id,
            revision: goal.revision,
            complete: goal.complete,
        });
        if run.committed.get().is_none() {
            return;
        }
        if let Some(status) = status.filter(|saved| saved.objective == *run.objective) {
            let summary = if status.complete {
                "Goal complete"
            } else {
                "Goal paused"
            };
            self.state.push_notice(
                NoticeKind::Info,
                format!("{summary} · {} checks · /goal for details", status.rounds),
            );
        }
    }
}
