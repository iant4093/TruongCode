//! Authorize actions against the exact worker and parent shown to the user.
//! No model output, thread label or title is an authority to switch or stop.
use super::{load_replay, Host, Overlay};
use crate::tui::state::workers::{Action, Row, STALE};
use opencode_core::AgentMode;
use opencode_storage::repository::{WorkerInventory, WorkerRecord};
use std::{collections::HashMap, path::PathBuf};
use uuid::Uuid;

type Cancel = Box<dyn Fn() -> bool + Send + Sync>;
pub(super) struct Active {
    ticket: Uuid,
    parent: Uuid,
    workspace: PathBuf,
    job: Option<u64>,
    mode: AgentMode,
    agent: Option<String>,
    snapshot: WorkerInventory,
    cancel: HashMap<Uuid, Cancel>,
}

fn same_path(
    previous: &WorkerInventory,
    current: &WorkerInventory,
    root: Uuid,
    mut target: Uuid,
) -> bool {
    if previous.root_created_at != current.root_created_at || root == target {
        return false;
    }
    for _ in 0..previous.rows.len() {
        let Some(first) = previous.rows.iter().find(|row| row.id == target) else {
            return false;
        };
        if !current.rows.iter().any(|next| {
            next.id == first.id
                && next.parent_id == first.parent_id
                && next.created_at == first.created_at
                && next.mode == first.mode
        }) {
            return false;
        }
        target = first.parent_id;
        if target == root {
            return true;
        }
    }
    false
}

fn cost(value: f64) -> String {
    if value < 0.0001 {
        "<$0.0001".into()
    } else if value >= 10000.0 {
        format!("${value:.2e}")
    } else {
        format!("${value:.4}")
    }
}

impl Host {
    fn worker_snapshot(&self, parent: Uuid) -> Result<WorkerInventory, &'static str> {
        if self.session_id != parent
            || self.state.session_id != Some(parent)
            || self.quitting
            || self.terminal_action.is_some()
            || self.state.worker_parent.is_some()
            || !self.state.prompt_available()
            || self.runner.session_id() != parent
            || self.runner.config().workspace_root != self.runtime.workspace_root
            || !self.workspace_identity_matches()
            || self.active_agent != self.state.active_agent
        {
            return Err(STALE);
        }
        self.runtime
            .repository
            .worker_inventory(parent, &self.runtime.workspace_key)
            .map_err(|_| "Could not verify workers in this project.")?
            .ok_or(STALE)
    }

    fn worker_running(&self, id: Uuid) -> bool {
        self.active_job.is_some()
            && (self
                .subtask
                .as_ref()
                .is_some_and(|task| task.child_session_id == id)
                || self
                    .turn_runner
                    .as_ref()
                    .is_some_and(|runner| runner.is_active_child(id)))
    }

    fn can_stop_worker(&self, record: &WorkerRecord) -> bool {
        let parent = self.session_id;
        self.active_job.is_some()
            && self.subtask.is_none()
            && self.state.busy
            && !self.state.cancelling
            && record.parent_id == parent
            && self.state.mode == AgentMode::Build
            && self.runner.mode() == AgentMode::Build
            && self.turn_runner.as_ref().is_some_and(|runner| {
                runner.session_id() == parent
                    && runner.config().workspace_root == self.runtime.workspace_root
                    && runner.mode() == AgentMode::Build
                    && !runner.is_cancelled()
                    && runner.is_active_child(record.id)
            })
    }

    fn install_workers(&mut self, snapshot: WorkerInventory) {
        let parent = self.session_id;
        let mut cancel: HashMap<Uuid, Cancel> = HashMap::new();
        let mut rows = Vec::with_capacity(snapshot.rows.len());
        for record in &snapshot.rows {
            let active = self.worker_running(record.id);
            if active && self.can_stop_worker(record) {
                if let Some(stop) = self
                    .turn_runner
                    .as_ref()
                    .and_then(|runner| runner.background_worker_cancel(record.id))
                {
                    cancel.insert(record.id, Box::new(stop));
                }
            }
            rows.push(Row {
                id: record.id,
                parent: (record.parent_id != parent).then_some(record.parent_id),
                mode: record.mode,
                active,
                cancel: cancel.contains_key(&record.id),
                requested: false,
                cost: record.recorded_usd.map(cost),
            });
        }
        let Overlay::Workers(menu) = &mut self.state.overlay else {
            return;
        };
        menu.update(rows, snapshot.truncated);
        self.worker_review = Some(Box::new(Active {
            ticket: menu.ticket,
            parent,
            workspace: self.runtime.workspace_root.clone(),
            job: self.active_job,
            mode: self.state.mode,
            agent: self.active_agent.clone(),
            snapshot,
            cancel,
        }));
    }

    fn worker_review_current(
        &self,
        review: &Active,
        target: Uuid,
        snapshot: &WorkerInventory,
    ) -> bool {
        matches!(&self.state.overlay, Overlay::Workers(menu)
            if menu.ticket == review.ticket && menu.session == review.parent
                && menu.row().is_some_and(|row| row.id == target))
            && review.parent == self.session_id
            && review.workspace == self.runtime.workspace_root
            && review.job == self.active_job
            && review.mode == self.state.mode
            && review.agent == self.active_agent
            && same_path(&review.snapshot, snapshot, review.parent, target)
            && matches!(self.runtime.repository.get_session_agent(review.parent), Ok(agent) if agent == review.agent)
    }

    fn request_worker_stop(
        &mut self,
        target: Uuid,
        snapshot: &WorkerInventory,
    ) -> Result<(), &'static str> {
        let Some(record) = snapshot.rows.iter().find(|row| row.id == target) else {
            return Err(STALE);
        };
        if !self.can_stop_worker(record)
            || !matches!(self.runtime.repository.get_session(self.session_id), Ok(Some(parent))
                if parent.parent_id.is_none() && parent.created_at == snapshot.root_created_at
                   && parent.workspace_path == self.runtime.workspace_key && parent.mode == AgentMode::Build)
        {
            return Err(STALE);
        }
        let review = self.worker_review.as_mut().ok_or(STALE)?;
        let Overlay::Workers(menu) = &mut self.state.overlay else {
            return Err(STALE);
        };
        let row = menu
            .rows
            .iter_mut()
            .find(|r| r.id == target && r.cancel && r.active)
            .ok_or(STALE)?;
        let stop = review.cancel.remove(&target).ok_or(STALE)?;
        if !stop() {
            return Err(STALE);
        }
        row.cancel = false;
        row.requested = true;
        menu.notice = Some("Stop requested. F5 checks the status.");
        Ok(())
    }

    async fn visit_worker(&mut self, record: &WorkerRecord) -> Result<(), &'static str> {
        if self.active_job.is_some()
            || self.turn_runner.is_some()
            || self.subtask.is_some()
            || self.state.busy
            || self.deferred_shell.is_some()
        {
            return Err(STALE);
        }
        if !self.state.composer.is_empty()
            || self.state.composer.has_recall_draft()
            || self.state.has_files()
            || self.state.queued().is_some()
        {
            if let Overlay::Workers(menu) = &mut self.state.overlay {
                menu.notice = Some("Finish your draft, files and queue before opening.");
            }
            return Ok(());
        }
        let repository = &self.runtime.repository;
        let worker = repository
            .get_session(record.id)
            .map_err(|_| STALE)?
            .filter(|row| {
                row.parent_id == Some(record.parent_id)
                    && row.created_at == record.created_at
                    && row.mode == record.mode
                    && row.workspace_path == self.runtime.workspace_key
            })
            .ok_or(STALE)?;
        let messages = load_replay(repository, &worker, self.options.mini_replay)
            .map_err(|_| "Unable to load this worker.")?;
        // Loading a transcript can take time. Never switch through a new
        // decision or silently redirect to a replacement in this position.
        self.drain_events();
        let current = self.worker_snapshot(self.session_id)?;
        if !self
            .worker_review
            .as_ref()
            .is_some_and(|review| self.worker_review_current(review, worker.id, &current))
        {
            return Err(STALE);
        }
        self.worker_review = None;
        self.state.close_overlay();
        self.activate_session(worker, &messages).await;
        Ok(())
    }

    async fn run_worker_action(
        &mut self,
        parent: Uuid,
        action: Action,
    ) -> Result<(), &'static str> {
        let snapshot = self.worker_snapshot(parent)?;
        let target = match action {
            Action::List => {
                self.install_workers(snapshot);
                return Ok(());
            }
            Action::Stop(id) | Action::Open(id) => id,
        };
        let review = self.worker_review.as_ref().ok_or(STALE)?;
        if !self.worker_review_current(review, target, &snapshot) {
            return Err(STALE);
        }
        if matches!(action, Action::Stop(_)) {
            return self.request_worker_stop(target, &snapshot);
        }
        let record = snapshot
            .rows
            .iter()
            .find(|row| row.id == target)
            .ok_or(STALE)?;
        self.visit_worker(record).await
    }

    pub(super) async fn workers_action(&mut self, id: Uuid) {
        self.drain_events();
        let Overlay::Workers(menu) = &mut self.state.overlay else {
            return;
        };
        let Some((_, action)) = menu.pending.filter(|(key, _)| *key == id) else {
            return;
        };
        let parent = menu.session;
        let prefer_busy = std::mem::take(&mut menu.prefer_busy);
        menu.pending = None;
        if let Err(message) = self.run_worker_action(parent, action).await {
            self.worker_review = None;
            if let Overlay::Workers(menu) = &mut self.state.overlay {
                menu.invalidate(message);
            }
        } else if prefer_busy && self.prefer_running_shells() {
            self.worker_review = None;
            if let [super::Effect::Jobs(id)] = self.state.switch_activity().as_slice() {
                self.authorize_jobs(*id);
            }
        }
    }

    pub(super) fn sync_workers(&mut self) {
        let Some(review) = &self.worker_review else {
            return;
        };
        if !matches!(&self.state.overlay, Overlay::Workers(menu) if menu.ticket == review.ticket) {
            self.worker_review = None;
        } else if self.session_id != review.parent
            || self.active_job != review.job
            || self.state.mode != review.mode
            || self.active_agent != review.agent
            || self.state.cancelling
        {
            self.worker_review = None;
            if let Overlay::Workers(menu) = &mut self.state.overlay {
                menu.invalidate(STALE);
            }
        }
    }
}
