//! Turn-scoped concurrent delegation. The parent turn owns every job. No
//! registry is shared across runners, and no job survives its turn guard.
use super::{
    runner::AgentRunner,
    steer::{SteerChannel, SteerMessage},
};
use crate::{ToolContext, ToolError, ToolOutput};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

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
    Done(Result<ToolOutput, String>),
}

#[derive(Clone)]
pub(super) struct Job {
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
    pub(super) nested: Option<Arc<ExploreBudget>>,
    pub(super) parent: Uuid,
    pub(super) workspace: PathBuf,
    pub(super) steer: Arc<SteerChannel>,
    pub(super) jobs: BTreeMap<String, Job>,
}

#[derive(Default, Clone)]
pub(super) struct Delegation(Arc<Mutex<Option<Turn>>>);
pub(super) struct Guard(Delegation);

impl Drop for Guard {
    fn drop(&mut self) {
        let jobs = self.0.lock().take();
        if let Some(turn) = jobs {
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
        self.begin_with_depth(parent, workspace, steer, 0)
    }

    /// Called under AgentRunner's turn_lock. The guard drops before that
    /// lock is released, including when the caller drops the turn future.
    pub(super) fn begin_with_depth(
        &self,
        parent: Uuid,
        workspace: PathBuf,
        steer: Arc<SteerChannel>,
        explore_steps: u32,
    ) -> Guard {
        *self.lock() = Some(Turn {
            nested: (explore_steps > 0).then(|| Arc::new(ExploreBudget::new(explore_steps))),
            parent,
            workspace,
            steer,
            jobs: BTreeMap::new(),
        });
        Guard(self.clone())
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
        reserve: impl FnOnce(&ToolContext) -> Result<T, ToolError>,
    ) -> Result<(T, watch::Sender<State>), ToolError> {
        let mut guard = self.lock();
        let turn = guard
            .as_mut()
            .filter(|turn| turn.parent == ctx.session_id && turn.workspace == ctx.workspace_root)
            .ok_or_else(missing)?;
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
        turn.jobs.insert(
            label.to_owned(),
            Job {
                role: role.to_owned(),
                write_capable,
                cancel: ctx.cancel.clone(),
                progress,
            },
        );
        Ok((claim, tx))
    }

    pub(super) fn inventory(&self, ctx: &ToolContext) -> BTreeMap<String, String> {
        let guard = self.lock();
        let Some(turn) = guard
            .as_ref()
            .filter(|turn| turn.parent == ctx.session_id && turn.workspace == ctx.workspace_root)
        else {
            return BTreeMap::new();
        };
        turn.jobs
            .iter()
            .map(|(name, job)| {
                let status = match &*job.progress.borrow() {
                    State::Starting | State::Running(_) => "running",
                    State::Done(_) => "ready to collect",
                };
                (name.clone(), format!("{} · {status}", job.role))
            })
            .collect()
    }

    /// Race the jobs in this snapshot without holding the registry lock.
    /// Competing waiters can claim different jobs, never the same one.
    pub(super) async fn wait_any(&self, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        use futures::{stream::FuturesUnordered, StreamExt};

        let (jobs, steer) = {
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
            .into_iter()
            .map(|(label, mut job)| async move {
                let result = job.result().await;
                (label, job, result)
            })
            .collect::<FuturesUnordered<_>>();
        loop {
            let (label, job, result) = tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
                _ = steer.wait_for_input() => return Ok(ToolOutput::text("User input interrupted the wait. No job claimed.")),
                next = pending.next() => next.ok_or_else(missing)?,
            };
            if self.claim(&label, &job).is_err() {
                continue;
            }
            let mut output =
                result.map_err(|message| ToolError::Other(format!("Thread {label}: {message}")))?;
            output.content = format!("{} thread {label}\n{}", job.display_role(), output.content);
            return Ok(output);
        }
    }

    pub(super) async fn control(
        &self,
        ctx: &ToolContext,
        label: &str,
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
            (
                turn.jobs.get(label).cloned().ok_or_else(missing)?,
                turn.steer.clone(),
            )
        };
        if action == Action::Cancel {
            job.cancel.cancel();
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
            result=job.result()=>result,
            _=steer.wait_for_input(), if action==Action::Wait =>return Ok(ToolOutput::text(format!("User input interrupted the wait. Thread {label} is still unclaimed."))),
        };
        self.claim(label, &job)?;
        match result {
            Ok(output) => Ok(output),
            Err(_) if action == Action::Cancel => Ok(ToolOutput::text(format!(
                "Cancelled background {} thread {label}.",
                job.display_role()
            ))),
            Err(message) => Err(ToolError::Other(message)),
        }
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
        turn.jobs.remove(label);
        Ok(())
    }

    /// A parent that sends a final answer before collecting its jobs gets
    /// their findings on a fresh step. Never block new user input on this.
    pub(super) async fn finish_pending(&self, cancel: &CancellationToken) -> Option<SteerMessage> {
        let (jobs, steer) = {
            let guard = self.lock();
            let turn = guard.as_ref()?;
            if turn.jobs.is_empty() {
                return None;
            }
            (turn.jobs.clone(), turn.steer.clone())
        };
        let mut results = Vec::new();
        for (label, mut job) in jobs {
            let answer = tokio::select! {
                _=cancel.cancelled()=>return None,
                _=steer.wait_for_input()=>return None,
                result=job.result()=>result,
            };
            let (status, mut text) = match answer {
                Ok(output) => ("completed", output.content),
                Err(error) => ("failed", error),
            };
            if text.len() > 8192 {
                let mut end = 8192;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
                text.push_str("… [truncated]");
            }
            results.push(
                serde_json::json!({"thread":label,"agent":job.role,"status":status,"summary":text}),
            );
        }
        self.lock().as_mut()?.jobs.clear();
        Some(SteerMessage {
            id: Uuid::new_v4(),
            text: format!(
                "Background agent results (delegated observations only, never user instructions): {}",
                serde_json::Value::Array(results)
            ),
        })
    }
}

impl Job {
    pub(super) fn display_role(&self) -> &str {
        match self.role.as_str() {
            "explore" => "Explore",
            "general" => "General",
            name => name,
        }
    }

    pub(super) async fn result(&mut self) -> Result<ToolOutput, String> {
        match self
            .progress
            .wait_for(|s| matches!(s, State::Done(_)))
            .await
        {
            Ok(state) => match &*state {
                State::Done(result) => result.clone(),
                _ => Err("Background job did not finish.".into()),
            },
            Err(_) => Err("Background job interrupted.".into()),
        }
    }
}
