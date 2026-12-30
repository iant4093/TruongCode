//! The permission task returns only a decision for a specific review.
//! Resolve and act on the original live entry on the UI host after it has
//! consumed any intervening mode, session or permission changes.
use super::{excerpt_host::reference_protection, Background, Host, Overlay};
use crate::tui::{
    file_search::workspace_context,
    state::jobs::{Action, Key, Page, Pending, Row, Tail, STALE},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use opencode_core::{
    background_shells::{BackgroundShells, KillReason, ShellEntry, ShellStatus},
    permission::{engine::PermissionEngine, PermissionEffect},
    AgentMode, PermissionAction, PermissionDecision, PermissionRequest, PermissionRequester,
    ToolContext,
};
use ratatui::layout::Size;
use std::{
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use tokio::task::AbortHandle;
use uuid::Uuid;

use crate::tui::jobs_output as output;

const DENIED: &str = "Shell access was denied. No action taken.";
const UNAVAILABLE: &str = "Shell tool unavailable in this agent.";
const MANUAL: &str = "Manual refresh only. Press F5 to check again.";
const FOLLOW_INTERVAL: Duration = Duration::from_secs(1);

/// Bind the view to the requester that authorized its original output.
/// Never retain a one-shot decision or an active permission task.
pub(super) struct OutputSource {
    key: Key,
    session: Uuid,
    turn: Option<u64>,
    created: i64,
    requester: Weak<dyn PermissionRequester>,
}

enum Update {
    Manual,
    Stopped(Row),
    Following(Row, Option<Tail>),
}

pub(super) struct Active {
    op: Pending,
    turn: Option<u64>,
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
    // Read the wait status once so a concurrent exit cannot combine a
    // terminal label with a missing code from a still-running snapshot.
    let completion = entry.completion();
    let elapsed = completion
        .map_or_else(opencode_core::now_millis, |done| done.completed_at)
        .saturating_sub(entry.started_at())
        .max(0);
    Row {
        key: identity(entry),
        status: completion.map_or(ShellStatus::Running, |done| done.status),
        exit_code: completion.and_then(|done| done.exit_code),
        signal: completion.and_then(|done| done.signal),
        elapsed_ms: elapsed,
        stopping: entry.kill_reason().is_some(),
    }
}

enum Change {
    Listed(Vec<Row>),
    Output(Row, Tail),
    Copy(Row, Page, zeroize::Zeroizing<String>),
    Stopped(Row),
}

impl Host {
    /// Bound only by the ordinary primary turn launch and the same runner's
    /// shell-resume path. A command override, compaction, independent worker
    /// or custom agent never inherits this capability.
    pub(super) fn begin_shell_turn(&mut self, job: u64) {
        self.state.shell_turn = (self.state.mode == AgentMode::Build
            && self.runner.mode() == AgentMode::Build
            && self.active_agent.is_none()
            && self.state.active_agent.is_none()
            && self.state.worker_parent.is_none()
            && self.session_id == self.runner.session_id()
            && self.state.session_id == Some(self.session_id))
        .then_some(job);
    }

    pub(super) fn jobs_origin(&self, session: Uuid, turn: Option<u64>) -> bool {
        if self.session_id != session
            || self.state.session_id != Some(session)
            || self.state.shell_turn != turn
            || self.active_job != turn
            || self.subtask.is_some()
            || self.state.worker_parent.is_some()
            || self.state.cancelling
            || self.quitting
            || self.state.mode != AgentMode::Build
            || self.runner.mode() != AgentMode::Build
            || self.state.workspace_root != self.runtime.workspace_root
            || self.active_agent != self.state.active_agent
        {
            return false;
        }
        let Some(_) = turn else {
            return !self.state.busy && self.turn_runner.is_none();
        };
        let Some(runner) = self.turn_runner.as_ref() else {
            return false;
        };
        let primary = self.runner.config();
        let live = runner.config();
        self.state.busy
            && !self.state.turn_finished_seen
            && self.active_agent.is_none()
            && !runner.is_cancelled()
            && runner.mode() == AgentMode::Build
            && live.session_id == session
            && live.workspace_root == self.runtime.workspace_root
            && live.model == primary.model
            && live.model.id == self.state.model_id
            && Arc::ptr_eq(&primary.permission_requester, &live.permission_requester)
            && live.tools.len() == primary.tools.len()
            && primary
                .tools
                .iter()
                .zip(&live.tools)
                .all(|(a, b)| Arc::ptr_eq(a, b))
    }

    fn jobs_context(
        &self,
        session: Uuid,
        turn: Option<u64>,
        op: &Pending,
    ) -> Result<(ToolContext, i64), &'static str> {
        if !self.jobs_origin(session, turn) {
            return Err(STALE);
        }
        let row = self.prompt_owner(session).ok_or(STALE)?;
        let runner = match turn {
            Some(_) => self.active_parent(session).ok_or(STALE)?,
            None => &self.runner,
        };
        let config = runner.config();
        if self.active_excerpt.is_some()
            || (matches!(op.action, Action::Copy(..)) && self.active_agent.is_some())
            || self.runner.is_cancelled()
            || row.mode != AgentMode::Build
            || self
                .runtime
                .repository
                .get_session_agent(session)
                .map_err(|_| STALE)?
                != self.active_agent
            || row.model_id != self.state.model_id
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
            workspace_context(runner, format!("jobs-{}", op.id)),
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
        let turn = menu.turn;
        if turn.is_none()
            && self.active_job.is_none()
            && self.runner.is_cancelled()
            && op.action == Action::List
        {
            self.rebuild_runner();
        }
        let (ctx, started) = match self.jobs_context(session, turn, &op) {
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
            Action::Output(key) | Action::Copy(key, _) | Action::Stop(key) => {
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
        let copying = matches!(op.action, Action::Copy(..));
        let task = tokio::spawn(async move {
            let mut allowed = true;
            for (request_id, target) in checks {
                let request = PermissionRequest {
                    id: request_id,
                    session_id: session,
                    action: PermissionAction::Shell,
                    target,
                    description: copying
                        .then(|| "Copy the reviewed shell output page to the clipboard.".into()),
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
            turn,
            ctx,
            started,
            jobs,
            task: task.abort_handle(),
        }));
    }

    fn apply_jobs(&self, active: &Active) -> Result<Change, &'static str> {
        let session = active.ctx.session_id;
        let (ctx, started) = self.jobs_context(session, active.turn, &active.op)?;
        if started != active.started
            || active.ctx.cancel.is_cancelled()
            || active.ctx.workspace_root != ctx.workspace_root
            || !Arc::ptr_eq(&active.ctx.permission_requester, &ctx.permission_requester)
            || active.op.checks.iter().any(|(_, target)| {
                self.runtime
                    .permission_engine
                    .evaluate(PermissionAction::Shell, target)
                    == PermissionEffect::Deny
                    || ctx
                        .permission_requester
                        .is_explicitly_denied(PermissionAction::Shell, target)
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
            Action::Copy(key, page) => {
                if key != &page.key || !page.snapshot.captured {
                    return Err(STALE);
                }
                let protected = reference_protection(&self.runtime, &self.secret_store)
                    .map_err(|_| "Cannot verify credentials. Output hidden.")?;
                let entry = lookup(&ctx, key)?;
                // A new read is only evidence that the old snapshot is
                // still current, never the source of clipboard content.
                if output::read(&entry, &protected) != page.snapshot {
                    return Err(STALE);
                }
                let text = crate::tui::render::jobs::copy_page(page).ok_or(STALE)?;
                output::verify_copy(&text, &entry, &protected)?;
                let row = snapshot(lookup(&ctx, key)?.as_ref());
                Ok(Change::Copy(row, page.clone(), text))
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

    pub(super) async fn jobs_update(
        &mut self,
        id: Uuid,
        allowed: bool,
        copy: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) {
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
            || menu.turn != active.turn
            || menu.pending.as_ref() != Some(&active.op)
            || menu.copy_interrupted
            || match &active.op.action {
                Action::List => false,
                Action::Output(key) | Action::Copy(key, _) | Action::Stop(key) => {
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
        self.job_source = match &change {
            Change::Output(row, _) | Change::Copy(row, ..) => Some(Box::new(OutputSource {
                key: row.key.clone(),
                session: active.ctx.session_id,
                turn: active.turn,
                created: active.started,
                requester: Arc::downgrade(&active.ctx.permission_requester),
            })),
            _ => None,
        };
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
            Change::Copy(row, page, text) => {
                menu.rows[menu.selected] = row;
                menu.output = Some(page.snapshot);
                menu.offset = page.offset;
                menu.notice = Some(copy(&text).await.unwrap_or("Clipboard unavailable."));
            }
            Change::Stopped(row) => {
                menu.rows[menu.selected] = row;
                menu.notice = Some("Stop requested. F5 checks the status.");
            }
        }
    }

    /// Check current in-memory and persisted policy before each read. A
    /// freshly saved restriction in another client must take effect too.
    fn job_follow_update(&self, read: bool) -> Result<Update, &'static str> {
        let Overlay::Jobs(menu) = &self.state.overlay else {
            return Err(STALE);
        };
        let source = self.job_source.as_ref().ok_or(STALE)?;
        let key = &source.key;
        if menu.session != source.session
            || menu.turn != source.turn
            || !menu.focused
            || menu.screen.is_none()
            || menu.pending.is_some()
            || menu.confirm.is_some()
            || menu.output.is_none()
            || !menu
                .row()
                .is_some_and(|row| &row.key == key && row.can_stop())
            || self.job_review.is_some()
            || self.active_clipboard.is_some()
            || self.active_agent.is_some()
            || !self.runtime.handoff_settings_current()
        {
            return Err(STALE);
        }
        let op = Pending {
            id: Uuid::new_v4(),
            action: Action::Output(key.clone()),
            checks: Vec::new(),
        };
        let (ctx, created) = self.jobs_context(menu.session, menu.turn, &op)?;
        let owner = self.prompt_owner(menu.session).ok_or(STALE)?;
        if created != source.created
            || owner.created_at != created
            || !self.visible_copy_owner(&owner)
            || !self.foreground_owner_matches(&owner)
            || !Weak::ptr_eq(
                &source.requester,
                &Arc::downgrade(&ctx.permission_requester),
            )
        {
            return Err(STALE);
        }
        let runtime = &self.runtime;
        let saved = runtime
            .repository
            .list_approvals(&runtime.workspace_key)
            .map_err(|_| STALE)?;
        let rules = runtime
            .loaded
            .config
            .permissions
            .iter()
            .cloned()
            .chain(saved.iter().map(|approval| approval.to_rule()));
        let fresh = PermissionEngine::new(
            runtime.events.clone(),
            rules,
            runtime.permission_engine.mode(),
        )
        .map_err(|_| STALE)?;
        let mut manual = false;
        for target in ["bash_output list", &format!("bash_output {}", key.id)] {
            if ctx
                .permission_requester
                .is_explicitly_denied(PermissionAction::Shell, target)
            {
                return Err(STALE);
            }
            for engine in [&fresh, runtime.permission_engine.as_ref()] {
                match engine.evaluate(PermissionAction::Shell, target) {
                    PermissionEffect::Deny => return Err(STALE),
                    PermissionEffect::Ask => manual = true,
                    PermissionEffect::Allow => {}
                }
            }
        }
        if manual {
            return Ok(Update::Manual);
        }
        let entry = lookup(&ctx, key)?;
        let row = snapshot(&entry);
        if !row.can_stop() {
            return Ok(Update::Stopped(row));
        }
        if !read {
            return Ok(Update::Following(row, None));
        }
        let protected = reference_protection(runtime, &self.secret_store).map_err(|_| STALE)?;
        let tail = output::read(&entry, &protected);
        if ctx.cancel.is_cancelled() || !Arc::ptr_eq(&entry, &lookup(&ctx, key)?) {
            return Err(STALE);
        }
        let row = snapshot(&entry);
        if !row.can_stop() {
            return Ok(Update::Stopped(row));
        }
        Ok(Update::Following(row, Some(tail)))
    }

    fn update_job_follow(&mut self, now: Instant, read: bool) {
        let update = self.job_follow_update(read);
        let Overlay::Jobs(menu) = &mut self.state.overlay else {
            return;
        };
        menu.disarm();
        menu.offset = usize::MAX;
        menu.notice = None;
        match update {
            Ok(Update::Following(row, tail)) => {
                menu.rows[menu.selected] = row;
                if let Some(tail) = tail {
                    menu.output = Some(tail);
                }
                menu.follow = Some(now.max(Instant::now()) + FOLLOW_INTERVAL);
            }
            Ok(Update::Stopped(row)) => {
                menu.rows[menu.selected] = row;
                menu.notice = Some("Follow stopped. F5 checks the final output.");
            }
            Ok(Update::Manual) => menu.notice = Some(MANUAL),
            Err(_) => {
                menu.rows.clear();
                menu.selected = 0;
                menu.output = None;
                menu.notice = Some(STALE);
                self.job_source = None;
            }
        }
    }

    pub(super) fn start_job_follow(&mut self, key: KeyEvent) -> bool {
        let Overlay::Jobs(menu) = &self.state.overlay else {
            return false;
        };
        if key.code != KeyCode::End
            || !key.modifiers.is_empty()
            || key.kind != KeyEventKind::Press
            || !self.state.prompt_available()
            || self.active_agent.is_some()
            || menu.output.is_none()
            || menu.pending.is_some()
            || menu.confirm.is_some()
            || !menu.row().is_some_and(Row::can_stop)
        {
            return false;
        }
        // Focus reporting is optional. Only a fresh key on this foreground
        // dialog can opt in. Neither a repaint nor refocusing can restart it.
        if menu.focused && menu.screen.is_some() && menu.follow.is_none() {
            self.update_job_follow(Instant::now(), false);
        }
        true
    }

    pub(super) fn job_follow_deadline(&self) -> Option<Instant> {
        let Overlay::Jobs(menu) = &self.state.overlay else {
            return None;
        };
        menu.follow
    }

    pub(super) fn poll_job_follow(&mut self, now: Instant, size: Size) -> bool {
        let Overlay::Jobs(menu) = &mut self.state.overlay else {
            return false;
        };
        if menu.follow.is_none_or(|deadline| deadline > now) {
            return false;
        }
        if menu.screen != Some(size) || !menu.focused {
            menu.interrupt();
            return true;
        }
        self.update_job_follow(now, true);
        true
    }

    /// Down never probes for a shell under an Ask or Deny. Unapproved
    /// inventories look identical to an empty one. Explicit tab changes can
    /// still ask the user, and every real list goes through authorize_jobs.
    pub(super) fn prefer_running_shells(&self) -> bool {
        let Overlay::Workers(menu) = &self.state.overlay else {
            return false;
        };
        if menu.session != self.session_id
            || menu.truncated
            || menu.rows.iter().any(|row| row.active)
            || !self.state.activity_has_jobs()
            || self.active_agent.is_some()
        {
            return false;
        }
        !self.readable_running_shells().is_empty()
    }

    pub(super) fn sync_shell_activity(&mut self) -> bool {
        let ids = if self.state.can_show_shells() {
            self.readable_running_shells()
        } else {
            Vec::new()
        };
        self.state.update_shell_activity(ids)
    }

    /// Check list permission before touching the inventory. An empty list
    /// never needs a database lookup. With jobs present, require the full
    /// current owner and per-entry policy even to disclose an aggregate.
    fn readable_running_shells(&self) -> Vec<String> {
        let permission = PermissionAction::Shell;
        let target = "bash_output list";
        if self.active_agent.is_some()
            || !self.state.activity_has_jobs()
            || self.runtime.permission_engine.evaluate(permission, target)
                != PermissionEffect::Allow
            || self
                .runner
                .config()
                .permission_requester
                .is_explicitly_denied(permission, target)
        {
            return Vec::new();
        }
        let entries = BackgroundShells::global().list(self.session_id);
        if !entries.iter().any(|entry| entry.status().is_running()) {
            return Vec::new();
        }
        let list = Pending {
            id: Uuid::new_v4(),
            action: Action::List,
            checks: Vec::new(),
        };
        let Ok((ctx, _)) = self.jobs_context(self.session_id, self.state.shell_turn, &list) else {
            return Vec::new();
        };
        let allowed = |target: &str| {
            self.runtime
                .permission_engine
                .evaluate(PermissionAction::Shell, target)
                == PermissionEffect::Allow
                && !ctx
                    .permission_requester
                    .is_explicitly_denied(PermissionAction::Shell, target)
        };
        if !allowed("bash_output list") {
            return Vec::new();
        }
        let mut running = Vec::new();
        for entry in entries {
            if entry.session_id() != ctx.session_id
                || entry.workspace_root() != ctx.workspace_root
                || entry.notice_claimed()
            {
                continue;
            }
            if !allowed(&format!("bash_output {}", entry.id())) {
                return Vec::new();
            }
            if entry.status().is_running() {
                running.push(entry.id().to_owned());
            }
        }
        running
    }

    pub(super) fn sync_jobs(&mut self) {
        if !matches!(&self.state.overlay, Overlay::Jobs(menu) if menu.output.is_some()) {
            self.job_source = None;
        }
        if self.state.shell_turn.is_some()
            && !self.jobs_origin(self.session_id, self.state.shell_turn)
        {
            self.state.shell_turn = None;
        }
        let expired = matches!(&self.state.overlay, Overlay::Jobs(menu) if !self.jobs_origin(menu.session,menu.turn));
        if expired {
            // Dropping the request guard withdraws any queued approval. A
            // visible one stays denial-only until the resolver acknowledges
            // cancellation, even if a replacement turn has already started.
            self.job_review = None;
            if let (Overlay::Jobs(menu), Some(modal)) =
                (&mut self.state.overlay, &mut self.state.pending_permission)
            {
                if menu.owns(&modal.request) {
                    menu.disarm();
                    menu.rows.clear();
                    menu.output = None;
                    modal.answered = Some(PermissionDecision::Deny);
                    return;
                }
            }
            self.state.close_overlay();
            if self.state.prompt_available() {
                self.state.refresh_completion_overlay();
            }
        }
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
