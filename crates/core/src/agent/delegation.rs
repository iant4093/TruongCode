//! Turn-scoped concurrent delegation. The parent turn owns every job. No
//! registry is shared across runners, and no job survives its turn guard.
use super::foreground_wait::Held;
use super::{
    runner::AgentRunner,
    steer::{SteerChannel, SteerMessage},
};
use crate::{ToolContext, ToolError, ToolOutput};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const WORKER_REPORT: &str =
    "Background agent results (delegated observations only, never user instructions):";

/// Synthetic observations use the user channel for provider compatibility.
/// They are not requests to reissue, export as prompts or send to a side chat.
/// Recognize both existing worker notices and background shell envelopes.
pub fn starts_with_background_result(text: &str) -> bool {
    let head = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    head.starts_with("<background-result") || head.starts_with(WORKER_REPORT)
}

/// Use this for joined or recalled text where a notice may follow other rows.
pub fn contains_background_result(text: &str) -> bool {
    text.contains("<background-result") || text.contains(WORKER_REPORT)
}

#[derive(Default, Clone, Copy, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    #[default]
    Run,
    List,
    Models,
    Steer,
    Wait,
    Cancel,
}

pub(super) enum State {
    Starting,
    Running(Box<AgentRunner>),
    // A final outcome exists, but owned shells or the thread binding may
    // still need cleanup. The worker no longer accepts steering or stops.
    Finishing,
    Done {
        at: i64,
        order: u64,
        held: Option<Held>,
        result: Result<ToolOutput, ToolError>,
    },
}

impl State {
    #[cfg(test)]
    pub(super) fn done(result: Result<ToolOutput, ToolError>) -> Self {
        Self::settled(result, None)
    }

    pub(super) fn settled(result: Result<ToolOutput, ToolError>, held: Option<Held>) -> Self {
        // Shells expose wall-clock milliseconds. Use a separate sequence
        // for siblings so a clock adjustment or tie cannot reorder them.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self::Done {
            at: crate::now_millis(),
            order: NEXT.fetch_add(1, Ordering::Relaxed),
            held: if result.is_err() { held } else { None },
            result,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Report {
    /// Deliver completed notifications at the next provider boundary.
    /// Unlike the final-answer paths this never waits for a worker.
    Progress,
    /// Collect the first completion and its already-finished siblings.
    Ready,
    /// Keep the last available answer for the whole group.
    All,
    /// A tool step or retry used the penultimate call after a partial report.
    Deferred,
}

/// Set once, immediately after the session is created or re-opened. The
/// binding survives transitions from Starting to Running to Done, including
/// failures after the parent received the ID.
pub(super) struct WorkerSession {
    pub(super) id: Uuid,
    pub(super) model: Option<String>,
}

pub(super) type SessionSender = watch::Sender<Option<WorkerSession>>;

#[derive(Clone)]
pub(super) struct Job {
    // A label or a child session may be reused later in this very turn.
    // Bind passive activity to the exact parent call, never the output.
    origin: Option<(Uuid, String)>,
    pub(super) notify_parent: bool,
    deferred: bool,
    session: watch::Receiver<Option<WorkerSession>>,
    pub(super) role: String,
    pub(super) write_capable: bool,
    pub(super) cancel: CancellationToken,
    pub(super) progress: watch::Receiver<State>,
}

/// One root turn owns the complete second-generation allowance. Holds no
/// runner, tool or job handle, so a worker cannot keep its parent alive.
pub(super) struct ExploreBudget {
    pub(super) cancel: CancellationToken,
    remaining: Mutex<Allowance>,
}

struct Allowance {
    starts: u8,
    steps: u32,
}

impl ExploreBudget {
    fn new(steps: u32) -> Self {
        Self {
            cancel: CancellationToken::new(),
            remaining: Mutex::new(Allowance { starts: 4, steps }),
        }
    }

    /// Reserve a start and its first provider step together before creating
    /// a session. Siblings race under this lock, never across an await.
    pub(super) fn reserve(&self) -> Result<u32, ToolError> {
        let mut left = self.remaining.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        if left.starts == 0 || left.steps == 0 {
            return Err(ToolError::InvalidInput(
                "The parent turn's nested Explore allowance is exhausted.".into(),
            ));
        }
        let limit = left.steps;
        left.starts -= 1;
        left.steps -= 1;
        Ok(limit)
    }

    pub(super) fn take_step(&self) -> bool {
        let mut left = self.remaining.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancel.is_cancelled() || left.steps == 0 {
            return false;
        }
        left.steps -= 1;
        true
    }
}

pub(super) struct Turn {
    pub(super) reserve_final_step: bool,
    pub(super) nested: Option<Arc<ExploreBudget>>,
    pub(super) parent: Uuid,
    pub(super) workspace: PathBuf,
    pub(super) steer: Arc<SteerChannel>,
    pub(super) jobs: BTreeMap<String, Job>,
    // Only a bounded label and generation, local to this parent turn.
    // A repeated cancel can identify idle work without retaining output,
    // a child runner, or an authority to act on a replacement worker.
    pub(super) idle: VecDeque<(String, Uuid)>,
    // Scope the automatic scheduling preference to this turn. This is not
    // an authority to use a worker. Every resume still resolves its route.
    titled: VecDeque<Uuid>,
    // Shared by write-capable launches from contiguous Build steps only.
    // This is a child of the root turn, never the root token itself.
    writers: CancellationToken,
}

impl Turn {
    fn collected(&mut self, label: &str) {
        if let Some((name, _)) = self.jobs.remove_entry(label) {
            if self.idle.len() >= 32 {
                self.idle.pop_front();
            }
            self.idle.push_back((name, Uuid::new_v4()));
        }
    }
}

#[derive(Default, Clone)]
pub(super) struct Delegation(Arc<Mutex<Option<Turn>>>);
pub(super) struct Guard(Delegation);

impl Drop for Guard {
    fn drop(&mut self) {
        let jobs = self.0.lock().take();
        if let Some(turn) = jobs {
            turn.writers.cancel();
            if let Some(budget) = turn.nested {
                budget.cancel.cancel();
            }
            for job in turn.jobs.into_values() {
                job.cancel.cancel();
            }
        }
    }
}

fn missing() -> ToolError {
    ToolError::InvalidInput(
        "No unclaimed background job with this thread in the active turn.".into(),
    )
}

impl Delegation {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, Option<Turn>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(test)]
    pub(super) fn begin(
        &self,
        parent: Uuid,
        workspace: PathBuf,
        steer: Arc<SteerChannel>,
    ) -> Guard {
        self.begin_with_depth(
            parent,
            workspace,
            steer,
            false,
            0,
            &CancellationToken::new(),
        )
    }

    /// Called under AgentRunner's turn_lock. The guard drops before that
    /// lock is released, including when the caller drops the turn future.
    pub(super) fn begin_with_depth(
        &self,
        parent: Uuid,
        workspace: PathBuf,
        steer: Arc<SteerChannel>,
        reserve_final_step: bool,
        explore_steps: u32,
        cancel: &CancellationToken,
    ) -> Guard {
        *self.lock() = Some(Turn {
            reserve_final_step,
            nested: (explore_steps > 0).then(|| Arc::new(ExploreBudget::new(explore_steps))),
            parent,
            workspace,
            steer,
            jobs: BTreeMap::new(),
            titled: VecDeque::new(),
            idle: VecDeque::new(),
            writers: cancel.child_token(),
        });
        Guard(self.clone())
    }

    /// Invoked under the mode read lock before advertising a Build step.
    /// Re-entering Build never revives earlier launches, permissions or
    /// the nested Explore allowance for this turn.
    pub(super) fn begin_build_step(&self, cancel: &CancellationToken) {
        if let Some(turn) = self.lock().as_mut() {
            if turn.writers.is_cancelled() {
                turn.writers = cancel.child_token();
                turn.nested = None;
            }
        }
    }

    pub(super) fn writer_scope(&self, ctx: &ToolContext) -> Result<CancellationToken, ToolError> {
        let guard = self.lock();
        // Standalone foreground tools have only their caller's mode and
        // cancellation context. Never borrow another active turn's scope.
        match guard.as_ref() {
            None => Ok(ctx.cancel.child_token()),
            Some(turn) if turn.parent == ctx.session_id && turn.workspace == ctx.workspace_root => {
                Ok(turn.writers.clone())
            }
            Some(_) => Err(missing()),
        }
    }

    /// Stop only write-capable workers on a transition to Plan/Explore.
    /// Keep the result slots available to the parent for collection.
    pub(super) fn stop_writers(&self) {
        let tokens: Vec<_> = {
            let turn = self.lock();
            let Some(turn) = turn.as_ref() else { return };
            // A transition out of Build revokes every nested permit for
            // this turn, including foreground calls awaiting permission.
            turn.jobs
                .values()
                .filter(|job| job.write_capable)
                .map(|job| job.cancel.clone())
                .chain(std::iter::once(turn.writers.clone()))
                .chain(turn.nested.iter().map(|budget| budget.cancel.clone()))
                .collect()
        };
        for token in tokens {
            token.cancel();
        }
    }

    /// Reserve the job and thread together. The callback is synchronous
    /// and never awaits a provider, another job or a permission decision.
    pub(super) fn register<T>(
        &self,
        label: &str,
        ctx: &mut ToolContext,
        role: &str,
        write_capable: bool,
        notify_parent: bool,
        reserve: impl FnOnce(&ToolContext) -> Result<T, ToolError>,
    ) -> Result<(T, watch::Sender<State>, SessionSender), ToolError> {
        let mut guard = self.lock();
        let turn = guard
            .as_mut()
            .filter(|turn| turn.parent == ctx.session_id && turn.workspace == ctx.workspace_root)
            .ok_or_else(missing)?;
        if write_capable && turn.writers.is_cancelled() {
            return Err(ToolError::Other(
                "Worker cancelled because its parent left Build mode.".into(),
            ));
        }
        if turn.jobs.contains_key(label) {
            return Err(ToolError::InvalidInput(
                "Wait for the previous background job before reusing this thread.".into(),
            ));
        }
        if turn.jobs.len() >= 4 {
            return Err(ToolError::InvalidInput(
                "Four background jobs are outstanding. Collect one with action=wait first.".into(),
            ));
        }
        let claim = reserve(ctx)?;
        ctx.cancel = ctx.cancel.child_token();
        let (tx, progress) = watch::channel(State::Starting);
        let (launch, session) = watch::channel(None);
        turn.idle.retain(|(name, _)| name != label);
        turn.jobs.insert(
            label.to_owned(),
            Job {
                origin: (!ctx.message_id.is_nil()
                    && ctx.call_id.len() <= 256
                    && !ctx.call_id.trim().is_empty()
                    && !ctx.call_id.chars().any(char::is_control))
                .then(|| (ctx.message_id, ctx.call_id.clone())),
                notify_parent,
                // A reserved last response cannot issue an explicit wait.
                // Keep manual workers out of progress notifications, but
                // collect any unclaimed results before that response. An
                // interrupted final join clears this flag for all siblings.
                deferred: notify_parent || turn.reserve_final_step,
                session,
                role: role.to_owned(),
                write_capable,
                cancel: ctx.cancel.clone(),
                progress,
            },
        );
        Ok((claim, tx, launch))
    }

    pub(super) fn remember_titled(
        &self,
        ctx: &ToolContext,
        id: Uuid,
        ready: &watch::Receiver<Option<WorkerSession>>,
    ) {
        let mut guard = self.lock();
        let Some(turn) = guard
            .as_mut()
            .filter(|turn| turn.parent == ctx.session_id && turn.workspace == ctx.workspace_root)
        else {
            return;
        };
        // Never recover the preference from a display label, tool output,
        // or a stale launch whose job was replaced under the same label.
        if !turn.jobs.values().any(|job| {
            !job.write_capable
                && job.notify_parent
                && job.session.same_channel(ready)
                && job.session_id() == Some(id)
        }) {
            return;
        }
        turn.titled.retain(|old| *old != id);
        if turn.titled.len() >= 256 {
            turn.titled.pop_front();
        }
        turn.titled.push_back(id);
    }

    pub(super) fn titled_this_turn(&self, ctx: &ToolContext, id: Uuid) -> bool {
        self.lock().as_ref().is_some_and(|turn| {
            turn.parent == ctx.session_id
                && turn.workspace == ctx.workspace_root
                && turn.titled.contains(&id)
        })
    }

    pub(super) fn session_job(&self, ctx: &ToolContext, id: Uuid) -> Option<(String, Job)> {
        let guard = self.lock();
        let turn = guard
            .as_ref()
            .filter(|t| t.parent == ctx.session_id && t.workspace == ctx.workspace_root)?;
        turn.jobs
            .iter()
            .find(|(_, job)| job.session_id() == Some(id))
            .map(|(k, v)| (k.clone(), v.clone()))
    }

    // The child can be registered before its first provider poll. During
    // that interval the parent may already have received launch success,
    // but the steering and cancellation controls must still stay closed.
    pub(super) fn launches(
        &self,
        parent: Uuid,
        workspace: &std::path::Path,
    ) -> Vec<(Uuid, Uuid, String)> {
        let guard = self.lock();
        let Some(turn) = guard
            .as_ref()
            .filter(|t| t.parent == parent && t.workspace == workspace)
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for job in turn.jobs.values() {
            let (Some((message, call)), Some(child)) = (&job.origin, job.session_id()) else {
                continue;
            };
            if child == parent
                || child.is_nil()
                || job.cancel.is_cancelled()
                || job.progress.has_changed().is_err()
                || turn
                    .jobs
                    .values()
                    .filter(|other| other.origin == job.origin || other.session_id() == Some(child))
                    .count()
                    != 1
            {
                continue;
            }
            let live = match &*job.progress.borrow() {
                State::Starting => true,
                State::Running(runner) => {
                    runner.session_id() == child
                        && runner.config().workspace_root == workspace
                        && !runner.is_cancelled()
                }
                State::Finishing | State::Done { .. } => false,
            };
            if live {
                out.push((child, *message, call.clone()));
            }
        }
        out
    }

    /// Verify the direct binding, without trusting a label or session ID
    /// alone. The job and runner must agree on the child's workspace and
    /// identity. A closed channel can retain an obsolete Running value.
    fn with_live_job<T>(
        turn: &Turn,
        parent: Uuid,
        workspace: &std::path::Path,
        child: Uuid,
        use_job: impl FnOnce(&Job) -> T,
    ) -> Option<T> {
        if turn.parent != parent || turn.workspace != workspace || parent == child {
            return None;
        }
        let mut matches = turn
            .jobs
            .values()
            .filter(|job| job.session_id() == Some(child));
        let job = matches.next()?;
        if matches.next().is_some()
            || job.cancel.is_cancelled()
            || job.progress.has_changed().is_err()
        {
            return None;
        }
        let state = job.progress.borrow();
        match &*state {
            State::Running(runner)
                if runner.session_id() == child
                    && runner.config().workspace_root == workspace
                    && !runner.is_cancelled() =>
            {
                Some(use_job(job))
            }
            _ => None,
        }
    }

    pub(super) fn worker_cancel(
        &self,
        parent: Uuid,
        workspace: PathBuf,
        child: Uuid,
    ) -> Option<impl Fn() -> bool + Send + Sync + 'static> {
        let original = {
            let guard = self.lock();
            // The launch channel is fresh on every registration, just like
            // progress, but never holds runner configuration or result text.
            Self::with_live_job(guard.as_ref()?, parent, &workspace, child, |job| {
                job.session.clone()
            })?
        };
        let owner = self.clone();
        Some(move || {
            let guard = owner.lock();
            let Some(turn) = guard.as_ref() else {
                return false;
            };
            Self::with_live_job(turn, parent, &workspace, child, |job| {
                if !job.session.same_channel(&original) {
                    return false;
                }
                // The registration lock serializes duplicate requests. Keep
                // the Running version borrowed until the request is issued.
                // The original waiter or normal end-of-turn report still owns
                // the result and will collect it exactly once.
                job.cancel.cancel();
                true
            })
            .unwrap_or(false)
        })
    }

    // A hidden writer still reserves its name until its result is collected.
    pub(super) fn has_job(&self, ctx: &ToolContext, label: &str) -> bool {
        self.lock().as_ref().is_some_and(|turn| {
            turn.parent == ctx.session_id
                && turn.workspace == ctx.workspace_root
                && turn.jobs.contains_key(label)
        })
    }

    #[cfg(test)]
    pub(super) fn inventory(&self, ctx: &ToolContext) -> BTreeMap<String, String> {
        self.inventory_with_ids(ctx, false)
    }

    pub(super) fn inventory_with_ids(
        &self,
        ctx: &ToolContext,
        include_ids: bool,
    ) -> BTreeMap<String, String> {
        let guard = self.lock();
        let Some(turn) = guard
            .as_ref()
            .filter(|turn| turn.parent == ctx.session_id && turn.workspace == ctx.workspace_root)
        else {
            return BTreeMap::new();
        };
        turn.jobs
            .iter()
            .filter(|(_, job)| !ctx.agent_mode.is_read_only() || !job.write_capable)
            .map(|(name, job)| {
                let status = job.status();
                let id = job
                    .session_id()
                    .filter(|_| include_ids)
                    .map(|id| format!(" · sessionID={id}"))
                    .unwrap_or_default();
                (name.clone(), format!("{} · {status}{id}", job.role))
            })
            .collect()
    }

    /// Race the jobs in this snapshot without holding the registry lock.
    /// Competing waiters can claim different jobs, never the same one.
    pub(super) async fn wait_any(&self, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        use futures::{stream::FuturesUnordered, StreamExt};

        let (mut jobs, steer) = {
            let guard = self.lock();
            let turn = guard
                .as_ref()
                .filter(|turn| {
                    turn.parent == ctx.session_id && turn.workspace == ctx.workspace_root
                })
                .ok_or_else(missing)?;
            (turn.jobs.clone(), turn.steer.clone())
        };
        let mut pending = jobs
            .values()
            .cloned()
            .map(Job::ready)
            .collect::<FuturesUnordered<_>>();
        loop {
            tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
                _ = steer.wait_for_input() => return Ok(ToolOutput::text("User input interrupted the wait. No job claimed.")),
                next = pending.next() => next.ok_or_else(missing)?,
            };
            if let Some((label, _)) = Job::oldest(&jobs) {
                if let Some(result) = self.collect_worker(&mut jobs, &label) {
                    return result;
                }
            }
        }
    }

    pub(super) fn collect_worker(
        &self,
        jobs: &mut BTreeMap<String, Job>,
        label: &str,
    ) -> Option<Result<ToolOutput, ToolError>> {
        let job = jobs.remove(label)?;
        self.claim(label, &job).ok()?;
        Some(
            job.outcome()
                .map(|mut output| {
                    output.content =
                        format!("{} thread {label}\n{}", job.display_role(), output.content);
                    output
                })
                .map_err(|error| {
                    ToolError::Other(job.with_prior(format!("Thread {label}: {error}")))
                }),
        )
    }

    pub(super) async fn control(
        &self,
        ctx: &ToolContext,
        label: &str,
        expected: Option<&Job>,
        action: Action,
        prompt: &str,
    ) -> Result<ToolOutput, ToolError> {
        let (mut job, steer) = {
            let guard = self.lock();
            let turn = guard
                .as_ref()
                .filter(|turn| {
                    turn.parent == ctx.session_id && turn.workspace == ctx.workspace_root
                })
                .ok_or_else(missing)?;
            if action == Action::Cancel
                && expected.is_none()
                && turn.idle.iter().any(|(name, _)| name == label)
            {
                return Ok(ToolOutput::text(format!("Thread {label} is already idle.")));
            }
            (
                turn.jobs
                    .get(label)
                    .filter(|current| {
                        expected.is_none_or(|job| job.progress.same_channel(&current.progress))
                    })
                    .cloned()
                    .ok_or_else(missing)?,
                turn.steer.clone(),
            )
        };
        if action == Action::Cancel {
            return self.cancel_one(ctx, label, job).await;
        }
        if action == Action::Steer {
            if job.write_capable && ctx.agent_mode.is_read_only() {
                return Err(ToolError::InvalidInput(
                    "Cannot steer a write-capable worker from a read-only mode.".into(),
                ));
            }
            ctx.check_permission(
                crate::PermissionAction::Subagent,
                format!("{}: {prompt}", job.role),
            )
            .await?;
            let current = tokio::select! {
                _=ctx.cancel.cancelled()=>return Err(ToolError::Cancelled),
                result=job.progress.wait_for(|s|!matches!(s,State::Starting))=>result.map_err(|_|missing())?,
            };
            let State::Running(child) = &*current else {
                return Err(ToolError::InvalidInput(
                    "The child finished. Collect its answer with action=wait, then resume it."
                        .into(),
                ));
            };
            child
                .steer(prompt)
                .map_err(|e| ToolError::InvalidInput(e.to_string()))?;
            drop(current);
            return Ok(ToolOutput::text(format!(
                "Steered background {} thread {label}.",
                job.display_role()
            )));
        }
        let result = tokio::select! {
            biased;
            _=ctx.cancel.cancelled()=>return Err(ToolError::Cancelled),
            _=steer.wait_for_input(), if action==Action::Wait =>return Ok(ToolOutput::text(format!("User input interrupted the wait. Thread {label} is still unclaimed."))),
            result=job.result()=>result,
        };
        self.claim(label, &job)?;
        // A child cancellation is a failed wait, never a parent cancellation.
        result.map_err(|error| ToolError::Other(job.with_prior(error.to_string())))
    }

    pub(super) fn claim(&self, label: &str, job: &Job) -> Result<(), ToolError> {
        let mut guard = self.lock();
        let turn = guard.as_mut().ok_or_else(missing)?;
        if !turn
            .jobs
            .get(label)
            .is_some_and(|other| other.progress.same_channel(&job.progress))
        {
            return Err(missing());
        }
        turn.collected(label);
        Ok(())
    }

    /// Only direct, live jobs already joined by this specific report.
    /// User-supplied thread names and prompts must not enter telemetry.
    pub(super) fn waiting(
        &self,
        parent: Uuid,
        workspace: &std::path::Path,
        report: Report,
    ) -> Vec<Uuid> {
        let launches = self.launches(parent, workspace);
        let guard = self.lock();
        let Some(turn) = guard
            .as_ref()
            .filter(|t| t.parent == parent && t.workspace == workspace)
        else {
            return Vec::new();
        };
        let mut ids = launches
            .into_iter()
            .filter_map(|(child, message, call)| {
                turn.jobs
                    .values()
                    .any(|job| {
                        job.session_id() == Some(child)
                            && job
                                .origin
                                .as_ref()
                                .is_some_and(|(m, c)| *m == message && c == &call)
                            && (!matches!(report, Report::Deferred) || job.deferred)
                            && job.completion().is_none()
                    })
                    .then_some(child)
            })
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids
    }

    /// Return unclaimed findings without waiting on a slow sibling when
    /// the parent still has time to act. Readiness never consumes a result.
    pub(super) async fn finish_pending(
        &self,
        cancel: &CancellationToken,
        report: Report,
    ) -> Option<SteerMessage> {
        use futures::{stream::FuturesUnordered, StreamExt};

        let (jobs, steer) = {
            let mut guard = self.lock();
            let turn = guard.as_mut()?;
            let mut jobs = turn.jobs.clone();
            if report == Report::Progress {
                jobs.retain(|_, job| job.notify_parent);
            } else if report == Report::Deferred {
                jobs.retain(|_, job| job.deferred);
            } else if report == Report::All {
                // A steer interrupting this last wait must go straight to
                // the next provider call without waiting a second time.
                for job in turn.jobs.values_mut() {
                    job.deferred = false;
                }
            }
            if jobs.is_empty() {
                return None;
            }
            (jobs, turn.steer.clone())
        };
        let mut waits = jobs
            .iter()
            .map(|(label, job)| async move { (label, job.result().await) })
            .collect::<FuturesUnordered<_>>();
        let mut ready = BTreeMap::new();
        while let Some((label, result)) = tokio::select! {
            biased;
            _ = cancel.cancelled() => return None,
            _ = steer.wait_for_input() => return None,
            next = waits.next() => next,
            _ = std::future::ready(()), if report == Report::Progress ||
                (report == Report::Ready && !ready.is_empty()) => None,
        } {
            ready.insert(label, result);
        }

        let (claimed, pending) = {
            let mut guard = self.lock();
            let turn = guard.as_mut()?;
            if cancel.is_cancelled() || steer.with(|state| state.pending() > 0) {
                return None;
            }
            let mut claimed = Vec::new();
            let mut pending = Vec::new();
            // A competing explicit wait may already have claimed a result
            // or even reused its label. Only claim this generation.
            for (label, job) in &jobs {
                if !turn
                    .jobs
                    .get(label)
                    .is_some_and(|live| live.progress.same_channel(&job.progress))
                {
                    continue;
                }
                if let Some(result) = ready.remove(label) {
                    turn.collected(label);
                    claimed.push((label, job, result));
                } else {
                    pending.push(label.as_str());
                }
            }
            if claimed.is_empty() {
                return None;
            }
            for label in &pending {
                if let Some(current) = turn.jobs.get_mut(*label) {
                    current.deferred = true;
                }
            }
            claimed.sort_by_key(|(_, job, _)| job.completion().map(|(order, _)| order));
            (claimed, pending)
        };
        let mut results = Vec::new();
        for (label, job, answer) in claimed {
            let (status, mut text) = match answer {
                Ok(output) => ("completed", output.content),
                Err(ToolError::Cancelled) => {
                    ("cancelled", job.with_prior("Subagent cancelled".into()))
                }
                Err(error) => ("failed", job.with_prior(error.to_string())),
            };
            if text.len() > 8192 {
                let mut end = 8192;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
                text.push_str("… [truncated]");
            }
            let mut row =
                serde_json::json!({"thread":label,"agent":job.role,"status":status,"summary":text});
            if job.notify_parent {
                if let Some(id) = job.session_id() {
                    row["sessionID"] = serde_json::json!(id);
                }
            }
            results.push(row);
        }
        let mut text = format!("{WORKER_REPORT} {}", serde_json::Value::Array(results));
        if !pending.is_empty() {
            text.push_str("\nStill running: ");
            text.push_str(&pending.join(", "));
        }
        Some(SteerMessage {
            id: Uuid::new_v4(),
            text,
        })
    }
}

impl Job {
    pub(super) fn session_id(&self) -> Option<Uuid> {
        self.session.borrow().as_ref().map(|s| s.id)
    }
    pub(super) fn matches_model(&self, id: &str) -> bool {
        self.session
            .borrow()
            .as_ref()
            .is_some_and(|session| session.model.as_deref() == Some(id))
    }
    pub(super) fn display_role(&self) -> &str {
        match self.role.as_str() {
            "explore" => "Explore",
            "general" => "General",
            name => name,
        }
    }

    pub(super) fn status(&self) -> &'static str {
        match &*self.progress.borrow() {
            State::Done { .. } => "ready to collect",
            _ if self.progress.has_changed().is_err() => "interrupted · ready to collect",
            State::Finishing => "finishing",
            _ if self.cancel.is_cancelled() => "stopping",
            _ => "running",
        }
    }

    fn completion(&self) -> Option<(u64, i64)> {
        match &*self.progress.borrow() {
            State::Done { order, at, .. } => Some((*order, *at)),
            _ if self.progress.has_changed().is_err() => Some((u64::MAX, i64::MAX)),
            _ => None,
        }
    }

    pub(super) fn oldest(jobs: &BTreeMap<String, Job>) -> Option<(String, i64)> {
        jobs.iter()
            .filter_map(|(label, job)| job.completion().map(|(order, at)| (order, label, at)))
            .min_by_key(|(order, _, _)| *order)
            .map(|(_, label, at)| (label.clone(), at))
    }

    pub(super) async fn ready(mut self) {
        let _ = self
            .progress
            .wait_for(|s| matches!(s, State::Done { .. }))
            .await;
    }

    // Read only after an exact claim, outside the turn and watch locks.
    // Keep the typed cancellation until then, including for batch cancels.
    pub(super) fn take_prior(&self) -> Option<String> {
        let held = match &*self.progress.borrow() {
            State::Done {
                held: Some(held),
                result: Err(_),
                ..
            } => held.clone(),
            _ => return None,
        };
        held.prior(self.session_id()?)
    }

    fn with_prior(&self, mut summary: String) -> String {
        if let Some(text) = self.take_prior() {
            summary.push_str("\n\nPartial worker output before background work finished:\n");
            summary.push_str(&text);
        }
        summary
    }

    fn outcome(&self) -> Result<ToolOutput, ToolError> {
        match &*self.progress.borrow() {
            State::Done { result, .. } => result.clone(),
            _ => Err(ToolError::Other("Background job interrupted.".into())),
        }
    }

    pub(super) async fn result(&self) -> Result<ToolOutput, ToolError> {
        self.clone().ready().await;
        self.outcome()
    }
}

#[cfg(test)]
mod report_tests {
    use super::*;
    use crate::agent::{AllowAllPermissionRequester, NoopFileTracker, NoopSnapshotManager};
    use crate::{AgentMode, EventBus};

    struct Fixture {
        owner: Delegation,
        ctx: ToolContext,
        steer: Arc<SteerChannel>,
        _guard: Guard,
    }
    impl Fixture {
        fn new() -> Self {
            let ctx = ToolContext {
                session_id: Uuid::new_v4(),
                message_id: Uuid::new_v4(),
                call_id: "wait".into(),
                workspace_root: "/work".into(),
                working_dir: "/work".into(),
                agent_mode: AgentMode::Build,
                cancel: CancellationToken::new(),
                file_tracker: Arc::new(NoopFileTracker),
                snapshots: Arc::new(NoopSnapshotManager),
                lsp_client: None,
                permission_requester: Arc::new(AllowAllPermissionRequester),
                events: EventBus::default(),
            };
            let owner = Delegation::default();
            let steer = Arc::new(SteerChannel::new());
            steer.with(|state| state.begin(10));
            let guard = owner.begin(ctx.session_id, ctx.workspace_root.clone(), steer.clone());
            Self {
                owner,
                ctx,
                steer,
                _guard: guard,
            }
        }
        fn start(&self, label: &str) -> watch::Sender<State> {
            self.owner
                .register(
                    label,
                    &mut self.ctx.clone(),
                    "explore",
                    false,
                    false,
                    |_| Ok(()),
                )
                .unwrap()
                .1
        }
        async fn report(&self, mode: Report) -> Option<String> {
            self.owner
                .finish_pending(&self.ctx.cancel, mode)
                .await
                .map(|response| response.text)
        }
    }
    #[test]
    fn titled_preference_needs_the_matching_launch_and_does_not_survive_a_turn() {
        let f = Fixture::new();
        let id = Uuid::new_v4();
        let (_, _tx, launch) = f
            .owner
            .register("review", &mut f.ctx.clone(), "explore", false, true, |_| {
                Ok(())
            })
            .unwrap();
        let (_, _other, foreign) = f
            .owner
            .register(
                "worker-other",
                &mut f.ctx.clone(),
                "explore",
                false,
                true,
                |_| Ok(()),
            )
            .unwrap();
        launch.send_replace(Some(WorkerSession { id, model: None }));
        let mut elsewhere = f.ctx.clone();
        elsewhere.workspace_root = "/elsewhere".into();
        f.owner.remember_titled(&elsewhere, id, &launch.subscribe());
        f.owner.remember_titled(&f.ctx, id, &foreign.subscribe());
        assert!(!f.owner.titled_this_turn(&f.ctx, id));
        f.owner.remember_titled(&f.ctx, id, &launch.subscribe());
        assert!(f.owner.titled_this_turn(&f.ctx, id));
        assert!(!f.owner.titled_this_turn(&elsewhere, id));
        let (label, job) = f.owner.session_job(&f.ctx, id).unwrap();
        f.owner.claim(&label, &job).unwrap();
        assert!(f.owner.titled_this_turn(&f.ctx, id));
        drop(f._guard);
        let _next = f.owner.begin(
            f.ctx.session_id,
            f.ctx.workspace_root.clone(),
            f.steer.clone(),
        );
        f.owner.remember_titled(&f.ctx, id, &launch.subscribe());
        assert!(!f.owner.titled_this_turn(&f.ctx, id));
    }

    #[tokio::test]
    async fn stale_session_control_does_not_cancel_a_replacement_even_for_the_same_child() {
        let f = Fixture::new();
        let id = Uuid::new_v4();
        let start = || {
            let (_, tx, launch) = f
                .owner
                .register(
                    "worker",
                    &mut f.ctx.clone(),
                    "explore",
                    false,
                    false,
                    |_| Ok(()),
                )
                .unwrap();
            launch.send_replace(Some(WorkerSession {
                id,
                model: Some("fast".into()),
            }));
            tx
        };
        let first = start();
        assert!(f.owner.session_job(&f.ctx, Uuid::new_v4()).is_none());
        let mut stranger = f.ctx.clone();
        stranger.session_id = Uuid::new_v4();
        assert!(f.owner.session_job(&stranger, id).is_none());
        stranger = f.ctx.clone();
        stranger.workspace_root = "/elsewhere".into();
        assert!(f.owner.session_job(&stranger, id).is_none());
        let (label, job) = f.owner.session_job(&f.ctx, id).unwrap();
        assert_eq!(label, "worker");
        assert!(job.matches_model("fast"));
        first.send_replace(done("first answer"));
        assert_eq!(
            f.owner
                .control(&f.ctx, &label, Some(&job), Action::Wait, "")
                .await
                .unwrap()
                .content,
            "first answer"
        );
        let second = start();
        second.send_replace(done("second answer"));
        assert!(f
            .owner
            .control(&f.ctx, &label, Some(&job), Action::Cancel, "")
            .await
            .is_err());
        let (_, new) = f.owner.session_job(&f.ctx, id).unwrap();
        assert!(!new.cancel.is_cancelled());
        assert_eq!(
            f.owner
                .control(&f.ctx, &label, Some(&new), Action::Wait, "")
                .await
                .unwrap()
                .content,
            "second answer"
        );
    }

    #[test]
    fn passive_launches_require_unique_bounded_calls_and_open_channels() {
        let f = Fixture::new();
        let mut ctx = f.ctx.clone();
        let child = Uuid::new_v4();
        let active = || f.owner.launches(f.ctx.session_id, &f.ctx.workspace_root);
        ctx.call_id = "调用-1".into();
        let (_, progress, link) = f
            .owner
            .register("hidden", &mut ctx, "general", false, false, |_| Ok(()))
            .unwrap();
        assert!(active().is_empty());
        link.send_replace(Some(WorkerSession {
            id: child,
            model: None,
        }));
        assert_eq!(active(), [(child, ctx.message_id, ctx.call_id.clone())]);
        assert!(f
            .owner
            .launches(Uuid::new_v4(), &ctx.workspace_root)
            .is_empty());
        assert!(f
            .owner
            .launches(ctx.session_id, std::path::Path::new("/other"))
            .is_empty());
        assert!(f
            .owner
            .worker_cancel(ctx.session_id, ctx.workspace_root.clone(), child)
            .is_none());
        let (_, other, link) = f
            .owner
            .register("reused", &mut ctx.clone(), "explore", false, false, |_| {
                Ok(())
            })
            .unwrap();
        link.send_replace(Some(WorkerSession {
            id: Uuid::new_v4(),
            model: None,
        }));
        assert!(active().is_empty(), "ambiguous pair");
        drop(other);
        f.owner.lock().as_mut().unwrap().jobs.remove("reused");
        assert_eq!(active().len(), 1);
        drop(progress);
        assert!(active().is_empty(), "stale starting channel");

        for id in [" ".into(), "bad\nid".into(), "é".repeat(129)] {
            let mut invalid = f.ctx.clone();
            invalid.call_id = id;
            let (_, progress, link) = f
                .owner
                .register("invalid", &mut invalid, "explore", false, false, |_| Ok(()))
                .unwrap();
            link.send_replace(Some(WorkerSession {
                id: Uuid::new_v4(),
                model: None,
            }));
            assert!(active().is_empty());
            drop(progress);
            f.owner.lock().as_mut().unwrap().jobs.remove("invalid");
        }
    }

    #[test]
    fn reviewed_worker_handle_rechecks_parent_workspace_and_running_channel() {
        use crate::agent::{AgentRunnerConfig, InMemoryMessageStore};
        struct Inert;
        #[async_trait::async_trait]
        impl crate::Provider for Inert {
            fn name(&self) -> &str {
                "inert"
            }
            async fn stream(
                &self,
                _: crate::CompletionRequest,
            ) -> Result<crate::provider::ProviderStream, crate::ProviderError> {
                panic!("no provider calls")
            }
        }
        let f = Fixture::new();
        let child = Uuid::new_v4();
        let parent = f.ctx.session_id;
        let root = f.ctx.workspace_root.clone();
        let mut ctx = f.ctx.clone();
        let (_, tx, launch) = f
            .owner
            .register("worker", &mut ctx, "explore", false, false, |_| Ok(()))
            .unwrap();
        launch.send_replace(Some(WorkerSession {
            id: child,
            model: None,
        }));
        let request = || f.owner.worker_cancel(parent, root.clone(), child);
        assert!(request().is_none(), "starting");
        let model = serde_json::from_value(serde_json::json!({
            "id": "test",
            "provider": "inert",
            "context_window": 1000,
            "max_output": 100
        }))
        .unwrap();
        let config = AgentRunnerConfig::new(
            child,
            Arc::new(Inert),
            model,
            "",
            Arc::new(InMemoryMessageStore::new()),
        )
        .with_workspace(root.clone(), root.clone());
        tx.send_replace(State::Running(Box::new(AgentRunner::new(config))));
        let running = || f.owner.launches(parent, &f.ctx.workspace_root);
        assert_eq!(running(), [(child, ctx.message_id, ctx.call_id.clone())]);
        let stop = request().unwrap();
        assert!(f
            .owner
            .worker_cancel(parent, "/different".into(), child)
            .is_none());
        assert!(f
            .owner
            .worker_cancel(Uuid::new_v4(), root.clone(), child)
            .is_none());
        f.owner.lock().as_mut().unwrap().workspace = "/different".into();
        assert!(!stop());
        f.owner.lock().as_mut().unwrap().workspace = root;
        f.owner.lock().as_mut().unwrap().parent = Uuid::new_v4();
        assert!(!stop());
        f.owner.lock().as_mut().unwrap().parent = parent;
        assert!(!ctx.cancel.is_cancelled());
        tx.send_replace(done("answer"));
        assert!(!stop() && !ctx.cancel.is_cancelled());
        assert!(running().is_empty());
    }

    fn done(text: &str) -> State {
        State::done(Ok(ToolOutput::text(text)))
    }

    #[tokio::test]
    async fn late_cancel_leaves_completed_answers_and_failures_collectable_once() {
        let f = Fixture::new();
        let first = f.start("success");
        let second = f.start("failure");
        first.send_replace(done("answer"));
        second.send_replace(State::done(Err(ToolError::Other(
            "provider rejected".into(),
        ))));
        for name in ["success", "failure"] {
            let old = f.owner.lock().as_ref().unwrap().jobs[name].clone();
            let output = f
                .owner
                .control(&f.ctx, name, None, Action::Cancel, "")
                .await
                .unwrap();
            assert!(output.content.contains("Already finished"), "{output:?}");
            assert!(!old.cancel.is_cancelled());
        }
        let report = f.report(Report::All).await.unwrap();
        assert_eq!(report.matches("answer").count(), 1);
        assert_eq!(report.matches("provider rejected").count(), 1);
        assert!(f.report(Report::All).await.is_none());
    }

    #[tokio::test]
    async fn late_cancel_does_not_turn_an_interruption_into_a_successful_stop() {
        let f = Fixture::new();
        drop(f.start("orphan"));
        assert!(f.owner.inventory(&f.ctx)["orphan"].contains("interrupted"));
        let output = f
            .owner
            .control(&f.ctx, "orphan", None, Action::Cancel, "")
            .await
            .unwrap();
        assert!(output.content.contains("Already finished"));
        let error = f.owner.wait_any(&f.ctx).await.unwrap_err().to_string();
        assert!(error.contains("interrupted"), "{error}");
        assert!(f.owner.wait_any(&f.ctx).await.is_err());
    }

    #[tokio::test]
    async fn completed_workers_are_claimed_in_completion_order_across_wait_and_report() {
        let f = Fixture::new();
        let last = f.start("alpha");
        let second = f.start("beta");
        let first = f.start("zeta");
        first.send_replace(done("one"));
        second.send_replace(done("two"));
        last.send_replace(done("three"));
        assert_eq!(
            f.owner.wait_any(&f.ctx).await.unwrap().content,
            "Explore thread zeta\none"
        );
        let report = f.report(Report::All).await.unwrap();
        assert!(report.find("two").unwrap() < report.find("three").unwrap());
        assert!(!report.contains("zeta"));
    }

    #[tokio::test]
    async fn read_only_inventory_hides_writer_ids_without_freeing_their_names() {
        let f = Fixture::new();
        let (_, state, link) = f
            .owner
            .register("writer", &mut f.ctx.clone(), "general", true, false, |_| {
                Ok(())
            })
            .unwrap();
        let id = Uuid::new_v4();
        link.send_replace(Some(WorkerSession { id, model: None }));
        let mut plan = f.ctx.clone();
        plan.agent_mode = AgentMode::Plan;
        assert!(f.owner.inventory_with_ids(&f.ctx, true)["writer"].contains(&id.to_string()));
        assert!(f.owner.inventory_with_ids(&plan, true).is_empty());
        assert!(f.owner.has_job(&plan, "writer"));
        assert!(f
            .owner
            .control(&plan, "writer", None, Action::Steer, "please edit")
            .await
            .is_err());
        f.owner.stop_writers();
        state.send_replace(State::done(Err(ToolError::Cancelled)));
        assert!(
            matches!(f.owner.control(&plan, "writer", None, Action::Wait, "").await, Err(ToolError::Other(message)) if message == "cancelled")
        );
        assert!(!plan.cancel.is_cancelled());
        assert!(!f.owner.has_job(&plan, "writer"));
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_grace_expires_without_claiming_a_late_answer() {
        let f = Fixture::new();
        let tx = f.start("inspect");
        let result = f
            .owner
            .control(&f.ctx, "inspect", None, Action::Cancel, "")
            .await
            .unwrap();
        assert!(result.content.contains("still pending"));
        assert!(f.owner.inventory(&f.ctx)["inspect"].contains("stopping"));
        tx.send_replace(done("late answer"));
        assert_eq!(
            f.owner.wait_any(&f.ctx).await.unwrap().content,
            "Explore thread inspect\nlate answer"
        );
    }

    #[tokio::test]
    async fn cancellation_racing_failure_preserves_the_error_for_wait() {
        let f = Fixture::new();
        let tx = f.start("inspect");
        let cancel = f.owner.control(&f.ctx, "inspect", None, Action::Cancel, "");
        tokio::pin!(cancel);
        assert!(futures::poll!(&mut cancel).is_pending());
        assert!(f.owner.inventory(&f.ctx)["inspect"].contains("stopping"));
        tx.send_replace(State::done(Err(ToolError::Other(
            "provider rejected".into(),
        ))));
        let output = cancel.await.unwrap();
        assert!(output.content.contains("Already finished"));
        assert!(f
            .owner
            .wait_any(&f.ctx)
            .await
            .unwrap_err()
            .to_string()
            .contains("provider rejected"));
        assert!(f.report(Report::All).await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn progress_never_joins_manual_or_running_jobs_and_preserves_the_last_answer() {
        let f = Fixture::new();
        let manual = f.start("manual");
        let start = |name: &str| {
            f.owner
                .register(name, &mut f.ctx.clone(), "explore", false, true, |_| Ok(()))
                .unwrap()
                .1
        };
        let slow = start("slow");
        let fast = start("fast");
        manual.send_replace(done("manual finding"));
        assert!(matches!(
            futures::poll!(Box::pin(f.report(Report::Progress))),
            std::task::Poll::Ready(None)
        ));
        fast.send_replace(done("early finding"));
        let text = f.report(Report::Progress).await.unwrap();
        assert!(text.contains("early finding") && text.contains("Still running: slow"));
        assert!(starts_with_background_result(&text));
        assert!(contains_background_result(&format!("before\n{text}")));
        assert!(!starts_with_background_result(&format!("before\n{text}")));
        assert!(!contains_background_result(
            "Background agent results are useful"
        ));
        assert!(!text.contains("manual"));
        assert_eq!(f.owner.inventory(&f.ctx).len(), 2);
        assert!(f.report(Report::Progress).await.is_none());
        let mut last = Box::pin(f.report(Report::Deferred));
        assert!(futures::poll!(&mut last).is_pending());
        slow.send_replace(done("late finding"));
        let text = last.await.unwrap();
        assert!(text.contains("late finding") && !text.contains("early finding"));
        let claimed = f
            .owner
            .control(&f.ctx, "manual", None, Action::Wait, "")
            .await
            .unwrap();
        assert_eq!(claimed.content, "manual finding");
        assert!(f.report(Report::All).await.is_none());
    }

    #[tokio::test]
    async fn input_and_stop_preempt_progress_and_explicit_claim_wins_once() {
        let f = Fixture::new();
        let (_, job, _) = f
            .owner
            .register("scan", &mut f.ctx.clone(), "explore", false, true, |_| {
                Ok(())
            })
            .unwrap();
        job.send_replace(done("available"));
        f.steer.submit("first").unwrap();
        assert!(f.report(Report::Progress).await.is_none());
        f.steer.with(|state| state.take_pending());
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(f
            .owner
            .finish_pending(&cancel, Report::Progress)
            .await
            .is_none());
        assert_eq!(
            f.owner
                .control(&f.ctx, "scan", None, Action::Wait, "")
                .await
                .unwrap()
                .content,
            "available"
        );
        assert!(f.report(Report::Progress).await.is_none());
        assert!(f.report(Report::Deferred).await.is_none());
    }

    #[tokio::test]
    async fn automatic_reports_claim_simultaneous_success_and_failure_once() {
        let f = Fixture::new();
        let held = f.start("first");
        let second = f.start("second");
        let third = f.start("third");
        let dropped = f.start("dropped");
        second.send_replace(done(&"✔".repeat(4096)));
        third.send_replace(State::done(Err(ToolError::Other("worker failed".into()))));
        drop(dropped);
        let first = f.report(Report::Ready).await.unwrap();
        assert!(first.contains("… [truncated]"));
        assert!(!first.contains(&"✔".repeat(2731)));
        assert_eq!(first.matches("worker failed").count(), 1);
        assert_eq!(first.matches("Background job interrupted").count(), 1);
        assert!(first.contains("Still running: first"));
        assert_eq!(f.owner.inventory(&f.ctx).len(), 1);
        held.send_replace(done("last finding"));
        let last = f.report(Report::Deferred).await.unwrap();
        assert!(last.contains("last finding"));
        assert!(!last.contains("worker failed"));
        assert!(f.report(Report::All).await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn last_response_waits_for_every_sibling_without_a_model_deadline() {
        let f = Fixture::new();
        let finished = f.start("ready");
        let pending = f.start("slow");
        finished.send_replace(done("ready result"));
        let mut report = Box::pin(f.report(Report::All));
        assert!(futures::poll!(&mut report).is_pending());
        tokio::time::advance(std::time::Duration::from_secs(600)).await;
        assert!(futures::poll!(&mut report).is_pending());
        pending.send_replace(done("eventual result"));
        let text = report.await.unwrap();
        assert!(text.contains("ready result") && text.contains("eventual result"));
        assert!(f.owner.inventory(&f.ctx).is_empty());
    }

    #[tokio::test]
    async fn steering_and_cancellation_beat_ready_automatic_and_named_results() {
        let f = Fixture::new();
        let ready = f.start("ready");
        ready.send_replace(done("still available"));
        f.steer.submit("priority").unwrap();
        assert!(f.report(Report::Ready).await.is_none());
        let result = f
            .owner
            .control(&f.ctx, "ready", None, Action::Wait, "")
            .await
            .unwrap();
        assert!(result.content.contains("interrupted"));
        f.steer.with(|state| state.take_pending());
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(f.owner.finish_pending(&cancel, Report::All).await.is_none());
        assert_eq!(
            f.owner
                .control(&f.ctx, "ready", None, Action::Wait, "")
                .await
                .unwrap()
                .content,
            "still available"
        );
        assert!(f.report(Report::Ready).await.is_none());
    }

    #[tokio::test]
    async fn an_explicit_wait_winning_the_race_never_claims_or_defers_a_reused_label() {
        let f = Fixture::new();
        let old = f.start("reusable");
        let other = f.start("other");
        let mut pending = Box::pin(f.report(Report::Ready));
        assert!(futures::poll!(&mut pending).is_pending());
        old.send_replace(done("claimed"));
        assert_eq!(
            f.owner
                .control(&f.ctx, "reusable", None, Action::Wait, "")
                .await
                .unwrap()
                .content,
            "claimed"
        );
        let new = f.start("reusable");
        assert!(pending.await.is_none());
        assert_eq!(f.owner.inventory(&f.ctx).len(), 2);
        // No automatic delivery occurred, so the last step owes no extra wait.
        let mut final_wait = Box::pin(f.report(Report::Deferred));
        assert!(matches!(
            futures::poll!(&mut final_wait),
            std::task::Poll::Ready(None)
        ));
        other.send_replace(done("other result"));
        new.send_replace(done("new result"));
        let report = f.report(Report::All).await.unwrap();
        assert!(!report.contains("claimed"));
        assert!(report.contains("other result") && report.contains("new result"));
    }

    #[tokio::test]
    async fn steering_the_last_response_does_not_restart_the_interrupted_wait() {
        let f = Fixture::new();
        let slow = f.start("slow");
        let ready = f.start("ready");
        ready.send_replace(done("early finding"));
        assert!(f
            .report(Report::Ready)
            .await
            .unwrap()
            .contains("early finding"));
        let mut all = Box::pin(f.report(Report::All));
        assert!(futures::poll!(&mut all).is_pending());
        f.steer.submit("new task").unwrap();
        assert!(all.await.is_none());
        f.steer.with(|state| state.take_pending());
        let mut final_wait = Box::pin(f.report(Report::Deferred));
        assert!(matches!(
            futures::poll!(&mut final_wait),
            std::task::Poll::Ready(None)
        ));
        slow.send_replace(done("late finding"));
        assert_eq!(
            f.owner
                .control(&f.ctx, "slow", None, Action::Wait, "")
                .await
                .unwrap()
                .content,
            "late finding"
        );
    }
}
