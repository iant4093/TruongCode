//! User-initiated, foreground-only goal approvals shared by both hosts.
//! No authorization is stored in SQLite. Reopening a goal requires a new
//! review of the exact transcript, objective, model, and local policy.
use super::{
    aside::{settings_current, Guard},
    AgentError, AgentRunner, LoadedConfig, ModelSpec, PermissionEngine, ReasoningEffort, Runtime,
    SessionRecord, SqliteRepository,
};
use crate::worktrees::WorkspaceDirectory;
use opencode_core::{
    agent::{GoalProgress, TurnGoal, MAX_GOAL_CHECKS, MAX_GOAL_OBJECTIVE},
    Message, PermissionAction, PermissionEffect,
};
use opencode_integrations::env_secrets::EnvSecretStore;
use opencode_storage::repository::SessionGoal;
use std::{
    fmt,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

const STALE: &str = "The chat or its settings changed. Review the goal again.";
const PRIVATE: &str = "The goal contains protected values or unsafe characters.";
const DENIED: &str = "This session does not allow interactive goal checks.";
const BLOCKED: &str = "No paused goal is available to resume in this chat.";
const HIDDEN: &str = "Hidden because the saved text is no longer safe to display.";

type Result<T> = std::result::Result<T, &'static str>;

/// A projection for display. Only an actively running host can mark a goal
/// active. Inactive, unfinished records always represent paused work.
#[derive(Clone, PartialEq, Eq)]
pub struct GoalStatus {
    /// One revision, invalidated by any replacement or progress write.
    pub revision: Uuid,
    /// Approved prompt, hidden if it now contains protected values.
    pub objective: String,
    /// Extra checks in the last explicitly started turn.
    pub rounds: u32,
    /// Consecutive checks without progress.
    pub stalls: u32,
    /// True only after the reviewer issued an unambiguous done verdict.
    pub complete: bool,
    /// Safe local explanation.
    pub reason: String,
}

impl fmt::Debug for GoalStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoalStatus")
            .field("revision", &self.revision)
            .field("rounds", &self.rounds)
            .field("complete", &self.complete)
            .finish_non_exhaustive()
    }
}

fn saved(runtime: &Runtime, owner: &SessionRecord) -> Result<Option<SessionGoal>> {
    let (row, goal) = snapshot(runtime, owner)?;
    if row != *owner {
        return Err(STALE);
    }
    Ok(goal)
}

fn snapshot(
    runtime: &Runtime,
    owner: &SessionRecord,
) -> Result<(SessionRecord, Option<SessionGoal>)> {
    if owner.workspace_path != runtime.workspace_key || owner.parent_id.is_some() {
        return Err(STALE);
    }
    runtime
        .repository
        .session_goal_snapshot(owner.id)
        .map_err(|_| STALE)?
        .ok_or(STALE)
}

impl GoalStatus {
    /// Read only a current top-level chat in the same workspace.
    pub fn read(
        runtime: &Runtime,
        store: &EnvSecretStore,
        owner: &SessionRecord,
    ) -> Result<Option<Self>> {
        Self::project(runtime, store, saved(runtime, owner)?)
    }

    /// Live progress only. Display rows do not track late title or timestamp
    /// updates. Require the same primary chat, workspace, creation, mode and
    /// model. Preparation, approval and clearing still require an exact row.
    pub fn for_display(
        runtime: &Runtime,
        store: &EnvSecretStore,
        owner: &SessionRecord,
    ) -> Result<Option<Self>> {
        let (row, goal) = snapshot(runtime, owner)?;
        if row.created_at != owner.created_at
            || row.workspace_path != owner.workspace_path
            || row.mode != owner.mode
            || row.model_id != owner.model_id
        {
            return Err(STALE);
        }
        Self::project(runtime, store, goal)
    }

    fn project(
        runtime: &Runtime,
        store: &EnvSecretStore,
        goal: Option<SessionGoal>,
    ) -> Result<Option<Self>> {
        let Some(goal) = goal else {
            return Ok(None);
        };
        let guard = Guard::new(runtime, store)?;
        let visible = |s: String| {
            if guard.automatic(&s) {
                s
            } else {
                HIDDEN.to_owned()
            }
        };
        Ok(Some(Self {
            revision: goal.revision,
            objective: visible(goal.objective),
            rounds: goal.rounds,
            stalls: goal.stalls,
            complete: goal.complete,
            reason: visible(goal.reason),
        }))
    }

    /// Hosts require explicit confirmation and an idle chat. Even a
    /// redacted record can be cleared without disclosing its contents.
    pub fn clear(
        &self,
        runtime: &Runtime,
        store: &EnvSecretStore,
        owner: &SessionRecord,
    ) -> Result<()> {
        if Self::read(runtime, store, owner)?.as_ref() != Some(self)
            || !runtime
                .repository
                .compare_exchange_goal(owner, Some(self.revision), None)
                .map_err(|_| STALE)?
        {
            return Err(STALE);
        }
        Ok(())
    }
}

/// A native review cannot be assembled by a webview or reconstructed from
/// the status projection. It is consumed when the user approves the send.
#[derive(PartialEq)]
pub struct GoalReview {
    owner: SessionRecord,
    prior: Option<Uuid>,
    stamp: Uuid,
    objective: String,
    resume: bool,
    max_checks: u32,
    model: ModelSpec,
    effort: Option<ReasoningEffort>,
    agent: Option<String>,
    workspace: PathBuf,
    workspace_identity: WorkspaceDirectory,
    directory: WorkspaceDirectory,
    saved_directory: Option<String>,
    step_limit: usize,
    db_path: PathBuf,
    target: String,
    loaded: LoadedConfig,
    guard: Guard,
}

impl fmt::Debug for GoalReview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoalReview")
            .field("session", &self.owner.id)
            .field("max_checks", &self.max_checks)
            .finish_non_exhaustive()
    }
}

impl GoalReview {
    /// Pass an objective to start or replace a goal. Pass None to request a
    /// fresh review for an unfinished goal. Nothing is started by this call.
    pub fn prepare(
        runtime: &Runtime,
        store: &EnvSecretStore,
        owner: &SessionRecord,
        runner: &AgentRunner,
        objective: Option<&str>,
    ) -> Result<Self> {
        let config = runner.config();
        let model = &config.model;
        let workspace = &runtime.workspace_root;
        let max_checks = config
            .max_steps_per_turn
            .saturating_sub(1)
            .min(MAX_GOAL_CHECKS as usize) as u32;
        let agent = runtime
            .repository
            .get_session_agent(owner.id)
            .map_err(|_| STALE)?;
        if runner.session_id() != owner.id
            || runner.is_cancelled()
            || runner.mode() != owner.mode
            || (agent.is_none() && model.id != owner.model_id)
            || model.retired_replacement.is_some()
            || config.workspace_root != *workspace
            || !settings_current(&runtime.loaded)
        {
            return Err(STALE);
        }
        let target = format!("goal:{}/{}", model.provider, model.id);
        if max_checks == 0
            || !runtime.allows_interactive_auxiliary(
                agent.as_deref().unwrap_or("build"),
                model,
                opencode_core::agent::AuxiliaryKind::Goal,
            )
        {
            return Err(DENIED);
        }
        let old = saved(runtime, owner)?;
        let guard = Guard::new(runtime, store)?;
        let resume = objective.is_none();
        let text = match objective {
            Some(text) => text,
            None => old
                .as_ref()
                .filter(|old| !old.complete)
                .map(|old| old.objective.as_str())
                .ok_or(BLOCKED)?,
        };
        if text.trim().is_empty() || text.chars().count() > MAX_GOAL_OBJECTIVE {
            return Err("Use an objective between 1 and 4,000 characters.");
        }
        if target.len() > 256
            || target.chars().any(char::is_control)
            || !guard.safe(&target)
            || !guard.automatic(text)
        {
            return Err(PRIVATE);
        }
        let workspace_identity = WorkspaceDirectory::open(workspace).map_err(|_| STALE)?;
        let directory = WorkspaceDirectory::open(
            &runtime
                .session_working_directory(owner.id)
                .map_err(|_| STALE)?,
        )
        .map_err(|_| STALE)?;
        let saved_directory = runtime
            .repository
            .session_directory(owner.id, &owner.workspace_path)
            .map_err(|_| STALE)?;
        let stamp = runtime
            .repository
            .review_prompt(owner)
            .map_err(|_| STALE)?
            .ok_or(STALE)?;
        Ok(Self {
            owner: owner.clone(),
            prior: old.as_ref().map(|old| old.revision),
            stamp,
            objective: text.to_owned(),
            resume,
            max_checks,
            model: model.clone(),
            effort: config.reasoning_effort,
            agent,
            workspace: workspace.clone(),
            workspace_identity,
            directory,
            saved_directory,
            step_limit: config.max_steps_per_turn,
            db_path: runtime.db_path.clone(),
            target,
            loaded: runtime.loaded.clone(),
            guard,
        })
    }

    /// Exact text that will be written and sent.
    pub fn objective(&self) -> &str {
        &self.objective
    }
    /// Whether this approval replaces a previous objective.
    pub fn replaces(&self) -> bool {
        !self.resume && self.prior.is_some()
    }
    /// Upper bound on additional verification calls, separate from the
    /// ordinary model steps available in the turn.
    pub fn max_checks(&self) -> u32 {
        self.max_checks
    }
    /// Same model is used for primary responses and tool-free checks.
    pub fn model_id(&self) -> &str {
        &self.model.id
    }

    /// Recheck all reviewed inputs against the actual runner at confirmation.
    pub fn approve(
        self,
        runtime: &Runtime,
        store: &EnvSecretStore,
        owner: &SessionRecord,
        runner: &AgentRunner,
    ) -> Result<ApprovedGoal> {
        let objective = (!self.resume).then_some(self.objective.as_str());
        if self != Self::prepare(runtime, store, owner, runner, objective)? {
            return Err(STALE);
        }
        Ok(ApprovedGoal {
            review: self,
            repo: runtime.repository.clone(),
            store: store.clone(),
            engine: Arc::clone(&runtime.permission_engine),
            provider: Arc::clone(&runner.config().provider),
            messages: Arc::clone(&runner.config().store),
            progress: Mutex::new(None),
            receipt: Mutex::new(None),
        })
    }
}

type CommitReceipt = Box<dyn FnOnce(&Message) + Send>;

/// One-use capability for AgentRunner::run_goal_turn. Ownership of the
/// session and revision are checked again at every step and before tools.
pub struct ApprovedGoal {
    review: GoalReview,
    repo: SqliteRepository,
    store: EnvSecretStore,
    engine: Arc<PermissionEngine>,
    provider: Arc<dyn opencode_core::Provider>,
    messages: Arc<dyn opencode_core::agent::MessageStore>,
    progress: Mutex<Option<SessionGoal>>,
    receipt: Mutex<Option<CommitReceipt>>,
}

impl fmt::Debug for ApprovedGoal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovedGoal")
            .field("review", &self.review)
            .finish_non_exhaustive()
    }
}

impl ApprovedGoal {
    /// Exact reviewed user prompt.
    pub fn objective(&self) -> &str {
        self.review.objective()
    }

    /// Install a local notification for successful persistence. No receipt
    /// is sent on a stale review, failed transaction, or early cancellation.
    #[must_use]
    pub fn on_commit(mut self, notify: impl FnOnce(&Message) + Send + 'static) -> Self {
        self.receipt = Mutex::new(Some(Box::new(notify)));
        self
    }

    fn protected(&self) -> bool {
        let review = &self.review;
        Guard::snapshot(&review.loaded, &review.workspace, &self.store)
            .is_ok_and(|guard| guard == review.guard)
            && self
                .engine
                .evaluate(PermissionAction::Subagent, &review.target)
                != PermissionEffect::Deny
            && settings_current(&review.loaded)
            && review.workspace_identity.is_current()
            && review.directory.is_current()
    }

    fn owner(&self) -> Option<SessionRecord> {
        let owner = &self.review.owner;
        let current = self.repo.get_session(owner.id).ok()??;
        // Saving messages and automatic titles can advance updated_at and
        // change the title while goal work is in progress.
        (owner.workspace_path == current.workspace_path
            && owner.created_at == current.created_at
            && current.parent_id.is_none()
            && owner.model_id == current.model_id
            && owner.mode == current.mode
            && self
                .repo
                .session_directory(owner.id, &owner.workspace_path)
                .ok()?
                == self.review.saved_directory
            && self.repo.get_session_agent(owner.id).ok()? == self.review.agent)
            .then_some(current)
    }
}

impl TurnGoal for ApprovedGoal {
    fn session_id(&self) -> Uuid {
        self.review.owner.id
    }
    fn objective(&self) -> &str {
        self.objective()
    }

    fn current(&self, runner: &AgentRunner) -> bool {
        let review = &self.review;
        let config = runner.config();
        if runner.session_id() != review.owner.id
            || config.workspace_root != review.workspace
            || config.model != review.model
            || runner.mode() != review.owner.mode
            || config.reasoning_effort != review.effort
            || config.max_steps_per_turn != review.step_limit
            || !Arc::ptr_eq(&self.messages, &config.store)
            || !Arc::ptr_eq(&self.provider, &config.provider)
            || !self.protected()
        {
            return false;
        }
        let Ok(progress) = self.progress.lock() else {
            return false;
        };
        let Some(owner) = self.owner() else {
            return false;
        };
        if let Some(expected) = progress.as_ref() {
            return self
                .repo
                .session_goal(&owner)
                .is_ok_and(|current| current.as_ref() == Some(expected));
        }
        owner == review.owner
            && self
                .repo
                .chat_window_review_matches(owner.id, review.stamp)
                .unwrap_or(false)
            && self
                .repo
                .session_goal(&owner)
                .is_ok_and(|current| current.map(|goal| goal.revision) == review.prior)
    }

    fn shareable(&self, text: &str) -> bool {
        self.review.guard.automatic(text) && self.protected()
    }

    fn append_prompt(&self, message: &Message) -> std::result::Result<(), AgentError> {
        let stale = || AgentError::Unsupported(STALE.into());
        let mut state = self.progress.lock().map_err(|_| stale())?;
        if state.is_some() || !self.protected() || self.owner().as_ref() != Some(&self.review.owner)
        {
            return Err(stale());
        }
        let goal = SessionGoal {
            revision: Uuid::new_v4(),
            objective: self.objective().to_owned(),
            rounds: 0,
            stalls: 0,
            complete: false,
            reason: "Paused if this turn was stopped or interrupted.".into(),
        };
        let review = &self.review;
        if !self
            .repo
            .append_goal_prompt(&review.owner, review.stamp, review.prior, &goal, message)
            .map_err(|_| stale())?
        {
            return Err(stale());
        }
        *state = Some(goal);
        drop(state);
        let receipt = self.receipt.lock().ok().and_then(|mut slot| slot.take());
        if let Some(receipt) = receipt {
            receipt(message);
        }
        Ok(())
    }

    fn save(&self, progress: GoalProgress) -> bool {
        let Ok(mut state) = self.progress.lock() else {
            return false;
        };
        let Some(previous) = state.as_ref() else {
            return false;
        };
        let Some(owner) = self.owner() else {
            return false;
        };
        let next = SessionGoal {
            revision: Uuid::new_v4(),
            objective: self.objective().to_owned(),
            rounds: progress.rounds,
            stalls: progress.stalls,
            complete: progress.complete,
            reason: progress.reason.into(),
        };
        if !self.protected()
            || !self
                .repo
                .compare_exchange_goal(&owner, Some(previous.revision), Some(&next))
                .unwrap_or(false)
        {
            return false;
        }
        *state = Some(next);
        true
    }
}

#[cfg(test)]
mod tests;
