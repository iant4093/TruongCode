//! The permission task returns only a decision for a specific review.
//! Resolve and act on the original live entry on the UI host after it has
//! consumed any intervening mode, session or permission changes.
use super::{excerpt_host::reference_protection, Background, Host, Overlay};
use crate::tui::{
    file_search::workspace_context,
    state::jobs::{Action, Key, Pending, Row, Tail, STALE},
};
use opencode_core::{
    background_shells::{BackgroundShells, KillReason, ShellEntry},
    permission::PermissionEffect,
    AgentMode, PermissionAction, PermissionDecision, PermissionRequest, ToolContext,
};
use std::sync::Arc;
use tokio::task::AbortHandle;
use uuid::Uuid;

#[path = "jobs_output.rs"]
mod output;

const DENIED: &str = "Shell access was denied. No action taken.";
const UNAVAILABLE: &str = "Shell tool unavailable in this agent.";

pub(super) struct Active {
    op: Pending,
    ctx: ToolContext,
    started: i64,
    jobs: Vec<Key>,
    task: AbortHandle,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.ctx.cancel.cancel();
        self.task.abort();
    }
}

fn identity(entry: &ShellEntry) -> Key {
    Key {
        id: entry.id().to_owned(),
        notification: entry.notification_id(),
    }
}

fn lookup(ctx: &ToolContext, key: &Key) -> Result<Arc<ShellEntry>, &'static str> {
    BackgroundShells::global()
        .find(ctx.session_id, &ctx.workspace_root, &key.id)
        .filter(|entry| {
            entry.session_id() == ctx.session_id
                && entry.notification_id() == key.notification
                && !entry.notice_claimed()
        })
        .ok_or(STALE)
}

fn snapshot(entry: &ShellEntry) -> Row {
    let elapsed = entry
        .completion()
        .map_or_else(opencode_core::now_millis, |done| done.completed_at)
        .saturating_sub(entry.started_at())
        .max(0);
    Row {
        key: identity(entry),
        status: entry.status(),
        elapsed_ms: elapsed,
        stopping: entry.kill_reason().is_some(),
    }
}

enum Change {
    Listed(Vec<Row>),
    Output(Row, Tail),
    Stopped(Row),
}

impl Host {
    fn jobs_context(
        &self,
        session: Uuid,
        op: &Pending,
    ) -> Result<(ToolContext, i64), &'static str> {
        let row = self.prompt_owner(session).ok_or(STALE)?;
        let config = self.runner.config();
        if self.active_job.is_some()
            || self.active_excerpt.is_some()
            || self.runner.is_cancelled()
            || self.state.mode != AgentMode::Build
            || self.runner.mode() != AgentMode::Build
            || row.mode != AgentMode::Build
            || self.active_agent != self.state.active_agent
            || self
                .runtime
                .repository
                .get_session_agent(session)
                .map_err(|_| STALE)?
                != self.active_agent
            || row.model_id != self.state.model_id
            || self.state.workspace_root != self.runtime.workspace_root
        {
            return Err(STALE);
        }
        let exposes = |name: &str| {
            config.tools.iter().any(|tool| {
                tool.name() == name
                    && tool.permission_action() == Some(PermissionAction::Shell)
                    && !tool.is_read_only()
            })
        };
        if !exposes("bash_output") || matches!(op.action, Action::Stop(_)) && !exposes("bash_kill")
        {
            return Err(UNAVAILABLE);
        }
        Ok((
            workspace_context(&self.runner, format!("jobs-{}", op.id)),
            row.created_at,
        ))
    }

    fn fail_jobs(&mut self, id: Uuid, message: &'static str) {
        if let Overlay::Jobs(menu) = &mut self.state.overlay {
            if menu
                .pending
                .as_ref()
                .is_some_and(|pending| pending.id == id)
            {
                menu.pending = None;
                menu.rows.clear();
                menu.selected = 0;
                menu.output = None;
                menu.disarm();
                menu.notice = Some(message);
            }
        }
    }

    pub(super) fn authorize_jobs(&mut self, id: Uuid) {
        let Overlay::Jobs(menu) = &self.state.overlay else {
            return;
        };
        let Some(mut op) = menu
            .pending
            .clone()
            .filter(|op| op.id == id && op.checks.is_empty())
        else {
            return;
        };
        if self.job_review.is_some() {
            return;
        }
        let session = menu.session;
        if self.active_job.is_none() && self.runner.is_cancelled() && op.action == Action::List {
            self.rebuild_runner();
        }
        let (ctx, started) = match self.jobs_context(session, &op) {
            Ok(value) => value,
            Err(message) => return self.fail_jobs(id, message),
        };
        let mut jobs = Vec::new();
        let mut add = |target: String| op.checks.push((Uuid::new_v4(), target));
        match &op.action {
            Action::List => {
                add("bash_output list".to_owned());
                for entry in BackgroundShells::global().list(session) {
                    if entry.workspace_root() == ctx.workspace_root
                        && entry.session_id() == session
                        && !entry.notice_claimed()
                    {
                        add(format!("bash_output {}", entry.id()));
                        jobs.push(identity(&entry));
                    }
                }
            }
            Action::Output(key) | Action::Stop(key) => {
                let Ok(entry) = lookup(&ctx, key) else {
                    return self.fail_jobs(id, STALE);
                };
                let stop = matches!(op.action, Action::Stop(_));
                if stop && !snapshot(&entry).can_stop() {
                    return self.fail_jobs(id, STALE);
                }
                add(format!(
                    "{} {}",
                    if stop { "bash_kill" } else { "bash_output" },
                    key.id
                ));
            }
        }
        let Overlay::Jobs(menu) = &mut self.state.overlay else {
            return;
        };
        menu.pending = Some(op.clone());
        let requester = ctx.permission_requester.clone();
        let cancel = ctx.cancel.clone();
        let sender = self.bg_tx.clone();
        let checks = op.checks.clone();
        let task = tokio::spawn(async move {
            let mut allowed = true;
            for (request_id, target) in checks {
                let request = PermissionRequest {
                    id: request_id,
                    session_id: session,
                    action: PermissionAction::Shell,
                    target,
                    description: None,
                };
                tokio::select! {
                    biased;
                    _=cancel.cancelled()=>return,
                    result=requester.request(request)=>{
                        if !matches!(result,Ok(PermissionDecision::Allow)) {allowed=false;break;}
                    }
                }
            }
            let _ = sender.send(Background::Jobs { id, allowed });
        });
        self.job_review = Some(Box::new(Active {
            op,
            ctx,
            started,
            jobs,
            task: task.abort_handle(),
        }));
    }

    fn apply_jobs(&self, active: &Active) -> Result<Change, &'static str> {
        let session = active.ctx.session_id;
        let (ctx, started) = self.jobs_context(session, &active.op)?;
        if started != active.started
            || active.ctx.cancel.is_cancelled()
            || active.ctx.workspace_root != ctx.workspace_root
            || !Arc::ptr_eq(&active.ctx.permission_requester, &ctx.permission_requester)
            || active.op.checks.iter().any(|(_, target)| {
                self.runtime
                    .permission_engine
                    .evaluate(PermissionAction::Shell, target)
                    == PermissionEffect::Deny
            })
        {
            return Err(STALE);
        }
        match &active.op.action {
            Action::List => {
                let rows = active
                    .jobs
                    .iter()
                    .filter_map(|key| lookup(&ctx, key).ok())
                    .map(|entry| snapshot(&entry))
                    .collect();
                Ok(Change::Listed(rows))
            }
            Action::Output(key) => {
                let protected = reference_protection(&self.runtime, &self.secret_store)
                    .map_err(|_| "Cannot verify credentials. Output hidden.")?;
                let entry = lookup(&ctx, key)?;
                Ok(Change::Output(
                    snapshot(&entry),
                    output::read(&entry, &protected),
                ))
            }
            Action::Stop(key) => {
                let entry = lookup(&ctx, key)?;
                if !entry.status().is_running() || !entry.request_kill(KillReason::Killed) {
                    return Err(STALE);
                }
                // Let the registered supervisor reap the child. The model's
                // completion notice remains unclaimed for normal delivery.
                Ok(Change::Stopped(snapshot(&entry)))
            }
        }
    }

    pub(super) fn jobs_update(&mut self, id: Uuid, allowed: bool) {
        if self
            .job_review
            .as_ref()
            .is_none_or(|active| active.op.id != id)
        {
            return;
        }
        self.drain_events();
        let Some(active) = self.job_review.take() else {
            return;
        };
        let Overlay::Jobs(menu) = &self.state.overlay else {
            return;
        };
        if menu.session != active.ctx.session_id
            || menu.pending.as_ref() != Some(&active.op)
            || match &active.op.action {
                Action::List => false,
                Action::Output(key) | Action::Stop(key) => {
                    menu.row().is_none_or(|row| row.key != *key)
                }
            }
        {
            return self.fail_jobs(id, STALE);
        }
        if !allowed {
            return self.fail_jobs(id, DENIED);
        }
        let change = match self.apply_jobs(&active) {
            Ok(value) => value,
            Err(message) => return self.fail_jobs(id, message),
        };
        let Overlay::Jobs(menu) = &mut self.state.overlay else {
            return;
        };
        menu.pending = None;
        menu.disarm();
        match change {
            Change::Listed(rows) => {
                let selected = menu
                    .row()
                    .and_then(|row| rows.iter().position(|next| next.key == row.key));
                menu.selected = selected.unwrap_or(0);
                menu.rows = rows;
            }
            Change::Output(row, tail) => {
                menu.rows[menu.selected] = row;
                menu.output = Some(tail);
                menu.offset = usize::MAX;
            }
            Change::Stopped(row) => {
                menu.rows[menu.selected] = row;
                menu.notice = Some("Stop requested. F5 checks the status.");
            }
        }
    }

    pub(super) fn sync_jobs(&mut self) {
        if self.job_review.as_ref().is_some_and(|active| {
            !matches!(&self.state.overlay,Overlay::Jobs(menu)
            if menu.pending.as_ref()==Some(&active.op) && menu.session==active.ctx.session_id)
        }) {
            self.job_review = None;
        }
        if let Some(session) = self.deferred_shell {
            if session != self.session_id || self.state.busy || self.quitting {
                self.deferred_shell = None;
            } else if !self.state.overlay.is_modal() && self.state.prompt_available() {
                self.deferred_shell = None;
                if BackgroundShells::global().pending_notice_count(session) > 0 {
                    self.start_auto_resume_turn();
                }
            }
        }
    }
}
