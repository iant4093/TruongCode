//! Authorize actions against the exact worker and parent shown to the user.
//! No model output, thread label or title is an authority to switch or stop.
#[path = "workers_host/history.rs"]
mod history;

use super::{load_replay, worker_pointer::Choice, Host, Overlay};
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
    observed_children: usize,
    cancel: HashMap<Uuid, Cancel>,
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

    // A child's TurnFinished can precede its delegated job settling. Use
    // only the owning runner's live registration, never terminal events,
    // to decide whether a worker is still running.
    fn worker_activity(&self, record: &WorkerRecord) -> (bool, bool) {
        if self.active_job.is_none() {
            return (false, false);
        }
        let direct = record.parent_id == self.session_id;
        if direct
            && self
                .subtask
                .as_ref()
                .is_some_and(|task| task.child_session_id == record.id)
        {
            return (true, false);
        }
        let running = self.turn_runner.as_ref().is_some_and(|runner| {
            runner.config().workspace_root == self.runtime.workspace_root
                && runner.session_id()
                    == self
                        .subtask
                        .as_ref()
                        .map_or(self.session_id, |task| task.child_session_id)
                && runner.is_active_child_of(record.parent_id, record.id)
        });
        // A registered nested Explore helper is visible at its root.
        // Other descendants can belong to a private child registry, so
        // absence here is not proof they have stopped.
        (running, !running && !direct)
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
                    && runner.is_active_child_of(record.parent_id, record.id)
            })
    }

    fn install_workers(&mut self, snapshot: WorkerInventory) {
        let parent = self.session_id;
        let mut cancel: HashMap<Uuid, Cancel> = HashMap::new();
        let mut rows = Vec::with_capacity(snapshot.rows.len());
        for record in &snapshot.rows {
            let (active, unknown) = self.worker_activity(record);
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
                created_at: record.created_at,
                unknown,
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
            observed_children: self.turn_children.len(),
            cancel,
        }));
    }

    fn worker_owner_current(&self, review: &Active) -> bool {
        matches!(&self.state.overlay, Overlay::Workers(menu)
            if menu.ticket == review.ticket && menu.session == review.parent)
            && review.parent == self.session_id
            && review.workspace == self.runtime.workspace_root
            && review.job == self.active_job
            && review.mode == self.state.mode
            && review.agent == self.active_agent
            && matches!(self.runtime.repository.get_session_agent(review.parent), Ok(agent) if agent == review.agent)
    }

    fn worker_review_current(
        &self,
        review: &Active,
        target: Uuid,
        snapshot: &WorkerInventory,
    ) -> bool {
        matches!(&self.state.overlay, Overlay::Workers(menu)
            if menu.row().is_some_and(|row| row.id == target))
            && review.snapshot.same_worker(snapshot, review.parent, target)
            && self.worker_owner_current(review)
    }

    // A coordinate refers to a particular inventory. Unlike an explicit
    // refresh, never follow a sibling insertion or a filter transition.
    fn same_worker_row(&self, review: &Active, snapshot: &WorkerInventory, row: &Row) -> bool {
        review.snapshot == *snapshot
            && review.observed_children == self.turn_children.len()
            && snapshot
                .rows
                .iter()
                .find(|r| r.id == row.id)
                .is_some_and(|record| {
                    row.parent == (record.parent_id != review.parent).then_some(record.parent_id)
                        && row.mode == record.mode
                        && row.created_at == record.created_at
                        && row.cost == record.recorded_usd.map(cost)
                        && (row.active, row.unknown) == self.worker_activity(record)
                        && row.cancel == review.cancel.contains_key(&row.id)
                })
    }

    pub(super) fn can_pick_worker(&self, row: &Row) -> bool {
        self.worker_review.as_ref().is_some_and(|review| {
            self.worker_owner_current(review)
                && self
                    .worker_snapshot(review.parent)
                    .is_ok_and(|snapshot| self.same_worker_row(review, &snapshot, row))
        })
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
        menu.reconcile_filtered(target);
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
        let review = self.worker_review.as_ref().ok_or(STALE)?;
        if !self.worker_history_allowed(&review.snapshot, record.id) {
            return Err("Worker transcript unavailable.");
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
            || !self.worker_history_allowed(&current, worker.id)
        {
            return Err(STALE);
        }
        self.worker_review = None;
        self.state.close_overlay();
        self.activate_session(worker, &messages).await;
        Ok(())
    }

    fn refreshed_workers(
        &mut self,
        snapshot: WorkerInventory,
        inspect: Option<Uuid>,
    ) -> Result<(), &'static str> {
        let Overlay::Workers(menu) = &self.state.overlay else {
            return Err(STALE);
        };
        let offset = menu.details.as_ref().map_or(0, |details| details.offset);
        let requested = menu.row().filter(|row| row.requested).map(|row| row.id);
        self.install_workers(snapshot);
        let Overlay::Workers(menu) = &mut self.state.overlay else {
            return Err(STALE);
        };
        if let Some(id) = requested {
            if let Some(row) = menu.rows.iter_mut().find(|row| row.id == id) {
                row.requested = row.active;
                row.cancel = false;
                menu.reconcile_filtered(id);
                menu.notice = Some("Stop requested. F5 checks the status.");
            }
        }
        if let Some(id) = inspect.filter(|id| menu.reconcile_filtered(*id)) {
            menu.inspect(id, offset)?;
        }
        Ok(())
    }

    async fn run_worker_action(
        &mut self,
        parent: Uuid,
        action: Action,
        pointed: Option<&Choice>,
    ) -> Result<(), &'static str> {
        let snapshot = self.worker_snapshot(parent)?;
        if let Some(pick) = pointed {
            if action != Action::Inspect(pick.row.id)
                || !pick.current(&self.state)
                || !self
                    .worker_review
                    .as_ref()
                    .is_some_and(|review| self.same_worker_row(review, &snapshot, &pick.row))
            {
                return Err(STALE);
            }
        }
        let target = match action {
            Action::List => {
                self.install_workers(snapshot);
                return Ok(());
            }
            Action::Stop(id) | Action::Open(id) | Action::Inspect(id) | Action::History(id) => id,
        };
        let review = self.worker_review.as_ref().ok_or(STALE)?;
        if !self.worker_review_current(review, target, &snapshot) {
            return Err(STALE);
        }
        if matches!(action, Action::History(_)) {
            return self.worker_history(target);
        }
        if matches!(action, Action::Inspect(_)) {
            return self.refreshed_workers(snapshot, Some(target));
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
        let pointed = menu.pointed.take();
        if let Err(message) = self
            .run_worker_action(parent, action, pointed.as_deref())
            .await
        {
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

    fn refresh_worker_activity(&mut self) -> Result<(), &'static str> {
        let review = self.worker_review.as_ref().ok_or(STALE)?;
        let Overlay::Workers(menu) = &self.state.overlay else {
            return Err(STALE);
        };
        // Child-session announcements only tell us when to look again.
        // Unchanged frames never open the database or re-arm controls.
        if menu.pending.is_some()
            || (review.observed_children == self.turn_children.len()
                && !review
                    .snapshot
                    .rows
                    .iter()
                    .zip(&menu.rows)
                    .any(|(record, row)| self.worker_activity(record) != (row.active, row.unknown)))
        {
            return Ok(());
        }
        let snapshot = self.worker_snapshot(review.parent)?;
        if review.snapshot.root_created_at != snapshot.root_created_at
            || menu
                .row()
                .is_some_and(|row| !self.worker_review_current(review, row.id, &snapshot))
        {
            return Err(STALE);
        }
        let inspect = menu.details.as_ref().map(|details| details.id);
        self.refreshed_workers(snapshot, inspect)
    }

    pub(super) fn sync_workers(&mut self) {
        let Some(review) = &self.worker_review else {
            return;
        };
        if !matches!(&self.state.overlay, Overlay::Workers(menu) if menu.ticket == review.ticket) {
            self.worker_review = None;
        } else if self.session_id != review.parent
            || self.state.session_id != Some(review.parent)
            || self.runtime.workspace_root != review.workspace
            || self.state.worker_parent.is_some()
            || self.active_job != review.job
            || self.state.mode != review.mode
            || self.active_agent != review.agent
            || self.state.active_agent != review.agent
            || !self.state.prompt_available()
            || self.refresh_worker_activity().is_err()
        {
            self.worker_review = None;
            if let Overlay::Workers(menu) = &mut self.state.overlay {
                menu.invalidate(STALE);
            }
        }
    }
}
