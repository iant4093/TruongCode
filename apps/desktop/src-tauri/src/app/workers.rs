//! Worker activity belongs to a displayed primary and one live turn. The
//! runner's cancellation closure captures the original launch channel, even
//! if another job later resumes the same child session.
use super::{
    AgentMode, AgentRunner, AppRuntime, EffortTarget, Inner, RunningTurn, DEFAULT_AGENT_ID,
};
use opencode_storage::repository::{SqliteRepository, WorkerInventory, WorkerRecord};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use uuid::Uuid;

const STALE: &str = "Worker activity changed. Refresh to review the current workers.";

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    pub chat: EffortTarget,
    pub created_at: i64,
    pub model_id: String,
    pub mode: AgentMode,
}

/// Minimal identity for an already visible launch on the main webview.
/// Kept separate from worker inventory and one-use stop tickets.
#[derive(Serialize)]
pub(crate) struct Launch {
    pub message_id: Uuid,
    pub call_id: String,
}

#[derive(Serialize)]
pub(crate) struct Activity {
    pub review_id: Uuid,
    pub rows: Vec<Row>,
    pub truncated: bool,
}

#[derive(Serialize)]
pub(crate) struct Row {
    pub id: Uuid,
    pub mode: AgentMode,
    /// Only present for an active helper of an already-listed live worker.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<Uuid>,
    pub ticket: Option<Uuid>,
}

struct Stop {
    ticket: Uuid,
    created_at: i64,
    mode: AgentMode,
    request: Box<dyn Fn() -> bool + Send + Sync>,
}

/// One bounded review. Neither a session UUID nor a label can stop a job.
pub(super) struct Review {
    id: Uuid,
    target: Target,
    display: Weak<AgentRunner>,
    turn: Uuid,
    actions: HashMap<Uuid, Stop>,
}

impl Review {
    pub(super) fn owns(&self, state: &Inner) -> bool {
        state.displayed_turn_id() == Some(self.turn)
            && state
                .runner
                .as_ref()
                .is_some_and(|runner| self.display.ptr_eq(&Arc::downgrade(runner)))
    }
}

impl Target {
    fn live<'a>(&self, state: &'a Inner) -> Result<&'a RunningTurn, &'static str> {
        let root = self.chat.session_id.ok_or(STALE)?;
        let display = state.runtime.as_ref().ok_or(STALE)?;
        let runner = state.runner.as_ref().ok_or(STALE)?;
        let session = state.session.as_ref().ok_or(STALE)?;
        let turn = state.running.get(&root).ok_or(STALE)?;
        if state.retired
            || state.transitioning
            || state.display_switching
            || !state.busy
            || state.user_shell.is_some()
            || state.pending_new_session
            || state.pending_turns.contains(&root)
            || session.id != root
            || session.parent_id.is_some()
            || session.created_at != self.created_at
            || session.workspace_path != self.chat.workspace
            || session.model_id != self.model_id
            || session.mode != self.mode
            || state.mode != self.mode
            || self.chat.check(state, display).is_err()
            || turn.command_parent.is_some()
            || turn.session_id != root
            || turn.runtime.workspace_key != self.chat.workspace
            || turn.runtime.workspace_root != display.workspace_root
            || [runner, &turn.runner].iter().any(|r| {
                r.session_id() != root
                    || r.config().workspace_root != display.workspace_root
                    || r.config().model.id != self.chat.model
                    || r.is_cancelled()
                    || r.mode() != self.mode
            })
        {
            return Err(STALE);
        }
        Ok(turn)
    }

    // The bounded, same-project storage query excludes archived workers and
    // verifies the root. Never hold the host mutex while collecting the tree.
    async fn family(&self, repository: SqliteRepository) -> Result<WorkerInventory, String> {
        let root = self.chat.session_id.ok_or(STALE)?;
        let owner = self.clone();
        tokio::task::spawn_blocking(move || {
            let inventory = repository
                .worker_inventory(root, &owner.chat.workspace)
                .map_err(|_| STALE)?
                .ok_or(STALE)?;
            let saved = repository
                .get_session(root)
                .map_err(|_| STALE)?
                .ok_or(STALE)?;
            if inventory.root_created_at != owner.created_at
                || saved.created_at != owner.created_at
                || saved.parent_id.is_some()
                || saved.model_id != owner.model_id
                || saved.mode != owner.mode
                || saved.workspace_path != owner.chat.workspace
                || repository
                    .get_session_agent(root)
                    .map_err(|_| STALE)?
                    .as_deref()
                    .unwrap_or(DEFAULT_AGENT_ID)
                    != owner.chat.agent
            {
                return Err(STALE);
            }
            Ok(inventory)
        })
        .await
        .map_err(|_| STALE)?
        .map_err(str::to_owned)
    }
}

impl AppRuntime {
    fn workers_available(&self) -> Result<(), &'static str> {
        if !self
            .pending_permissions
            .lock()
            .map_err(|_| STALE)?
            .is_empty()
            || !self.questions.pending().is_empty()
            || !self.secrets.pending().is_empty()
        {
            return Err(STALE);
        }
        Ok(())
    }

    pub(crate) async fn session_worker_launches(
        &self,
        target: Target,
        turn_id: Uuid,
    ) -> Result<Vec<Launch>, String> {
        let state = self.inner.lock().await;
        let turn = target.live(&state)?;
        if turn.id != turn_id {
            return Err(STALE.into());
        }
        Ok(turn
            .runner
            .active_worker_launches()
            .into_iter()
            .map(|(message_id, call_id)| Launch {
                message_id,
                call_id,
            })
            .collect())
    }

    pub(crate) async fn list_session_workers(&self, target: Target) -> Result<Activity, String> {
        let review_id = Uuid::new_v4();
        let repository = {
            let mut state = self.inner.lock().await;
            self.workers_available()?;
            let turn = target.live(&state)?;
            let repository = turn.runtime.repository.clone();
            state.worker_review = Some(Review {
                id: review_id,
                display: Arc::downgrade(state.runner.as_ref().ok_or(STALE)?),
                turn: turn.id,
                target: target.clone(),
                actions: HashMap::new(),
            });
            repository
        };
        let inventory = target.family(repository).await?;
        let mut state = self.inner.lock().await;
        self.workers_available()?;
        let turn = target.live(&state)?;
        let mut actions = HashMap::new();
        let mut rows: Vec<Row> = Vec::new();
        let root = turn.session_id;
        for WorkerRecord {
            id,
            parent_id,
            created_at,
            mode,
            ..
        } in inventory.rows
        {
            if !turn.runner.is_active_child_of(parent_id, id) {
                continue;
            }
            // Storage walks parents first. Only a running direct General
            // worker may have a registered, read-only Explore helper. Never
            // manufacture an idle ancestor or a stop action for a helper.
            if parent_id != root {
                if mode == AgentMode::Explore
                    && rows.iter().any(|row| {
                        row.id == parent_id
                            && row.parent_id.is_none()
                            && row.mode == AgentMode::Build
                    })
                    && turn.runner.is_active_child_of(root, parent_id)
                {
                    rows.push(Row {
                        id,
                        parent_id: Some(parent_id),
                        mode,
                        ticket: None,
                    });
                }
                continue;
            }
            let ticket = turn.runner.background_worker_cancel(id).map(|request| {
                let ticket = Uuid::new_v4();
                actions.insert(
                    id,
                    Stop {
                        ticket,
                        created_at,
                        mode,
                        request: Box::new(request),
                    },
                );
                ticket
            });
            rows.push(Row {
                id,
                parent_id: None,
                mode,
                ticket,
            });
        }
        if !state
            .worker_review
            .as_ref()
            .is_some_and(|r| r.id == review_id && r.owns(&state))
        {
            return Err(STALE.into());
        }
        state.worker_review.as_mut().ok_or(STALE)?.actions = actions;
        Ok(Activity {
            review_id,
            rows,
            truncated: inventory.truncated,
        })
    }

    pub(crate) async fn dismiss_session_workers(&self, review_id: Uuid) {
        let mut state = self.inner.lock().await;
        if state
            .worker_review
            .as_ref()
            .is_some_and(|r| r.id == review_id)
        {
            state.worker_review = None;
        }
    }

    pub(crate) async fn stop_session_worker(
        &self,
        target: Target,
        review_id: Uuid,
        id: Uuid,
        ticket: Uuid,
    ) -> Result<bool, String> {
        // Spend the ticket before any asynchronous recheck. A late refresh,
        // display change, or prompt arriving during the read vetoes the stop.
        let (stop, repository) = {
            let mut state = self.inner.lock().await;
            let review = state
                .worker_review
                .as_mut()
                .filter(|r| {
                    r.id == review_id
                        && r.target == target
                        && target.mode == AgentMode::Build
                        && r.actions.get(&id).is_some_and(|stop| stop.ticket == ticket)
                })
                .ok_or(STALE)?;
            let stop = review.actions.remove(&id).ok_or(STALE)?;
            self.workers_available()?;
            (stop, target.live(&state)?.runtime.repository.clone())
        };
        let current = target.family(repository).await?;
        if !current.rows.iter().any(|row| {
            Some(row.parent_id) == target.chat.session_id
                && row.id == id
                && row.created_at == stop.created_at
                && row.mode == stop.mode
        }) {
            return Err(STALE.into());
        }
        let state = self.inner.lock().await;
        let turn = target.live(&state)?;
        self.workers_available()?;
        if !state
            .worker_review
            .as_ref()
            .is_some_and(|r| r.id == review_id && r.owns(&state))
            || !turn.runner.is_active_child_of(turn.session_id, id)
            || !(stop.request)()
        {
            return Err(STALE.into());
        }
        Ok(true)
    }
}
