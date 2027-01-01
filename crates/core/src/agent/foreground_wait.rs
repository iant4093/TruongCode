//! Bounded waits at a turn's existing step boundaries. The foreground
//! budget measures only time spent waiting. Worker jobs keep their own
//! launch deadlines, even while the worker is doing other work.
use super::{delegation::Report, AgentError, AgentRunner, SteerMessage};
use crate::{
    background_shells::{self, BackgroundNotice, ShellEntry},
    event::AgentEvent,
};
use futures::{stream::FuturesUnordered, FutureExt, StreamExt};
use std::{collections::HashSet, future::Future, time::Duration};
use tokio::time::Instant;
use uuid::Uuid;

mod held;
pub(super) use held::Held;

#[derive(Clone)]
pub(super) enum Policy {
    /// The caller asked to wait for all foreground-owned work.
    Foreground(Duration),
    /// Subagents clean up their shells on return. Join only finite jobs.
    Worker(Option<Held>),
}

pub(super) struct Wait {
    worker: bool,
    held: Option<Held>,
    remaining: Option<Duration>,
    final_join_started: bool,
    // Bound to freshly generated assistant message IDs, not tool names,
    // model-supplied call IDs or a clock shared by other sessions.
    steps: HashSet<Uuid>,
}

impl Wait {
    pub(super) fn new(policy: Option<Policy>) -> Self {
        Self {
            worker: matches!(policy, Some(Policy::Worker(_))),
            held: match policy.as_ref() {
                Some(Policy::Worker(held)) => held.clone(),
                _ => None,
            },
            remaining: match policy {
                Some(Policy::Foreground(budget)) => Some(budget),
                _ => None,
            },
            final_join_started: false,
            steps: HashSet::new(),
        }
    }

    fn enabled(&self) -> bool {
        self.worker || self.remaining.is_some()
    }

    fn joins(&self, runner: &AgentRunner, entry: &ShellEntry) -> bool {
        self.owns(runner, entry)
            && !entry.notice_claimed()
            && (!self.worker || entry.deadline().is_some())
    }

    // Do not start a second wait if a steer interrupted the first one.
    pub(super) fn reserve_last_call(&self) -> bool {
        self.enabled() && !self.final_join_started
    }

    pub(super) fn expect_step(&mut self, id: Uuid) {
        if self.enabled() {
            self.steps.insert(id);
        }
    }

    fn owns(&self, runner: &AgentRunner, entry: &ShellEntry) -> bool {
        entry.workspace_root() == runner.config.workspace_root
            && entry.session_id() == runner.session_id()
            && entry.origin().is_some_and(|id| self.steps.contains(&id))
    }

    pub(super) fn notices(&self, runner: &AgentRunner) -> Vec<BackgroundNotice> {
        let registry = background_shells::global();
        if !self.enabled() {
            return registry.take_pending_notices(runner.session_id());
        }
        registry.take_matching_notices(runner.session_id(), |entry| self.owns(runner, entry))
    }

    pub(super) fn outstanding(&self, runner: &AgentRunner) -> bool {
        self.enabled()
            && background_shells::global()
                .list(runner.session_id())
                .iter()
                .any(|entry| self.joins(runner, entry))
    }

    async fn timed<T>(&mut self, future: impl Future<Output = T>) -> Result<T, AgentError> {
        let Some(remaining) = self.remaining else {
            return Ok(future.await);
        };
        let start = Instant::now();
        let result = tokio::time::timeout(remaining, future).await;
        self.remaining = Some(remaining.saturating_sub(start.elapsed()));
        result.map_err(|_| AgentError::JobWaitTimeout)
    }

    pub(super) async fn workers(
        &mut self,
        runner: &AgentRunner,
        report: Report,
    ) -> Result<Option<SteerMessage>, AgentError> {
        let wait = runner.collect_workers(report);
        if self.remaining.is_none() {
            return Ok(wait.await);
        }
        tokio::pin!(wait);
        // A completed report is part of normal step processing. Only
        // announce a wait if the existing worker join actually blocks.
        if let Some(result) = wait.as_mut().now_or_never() {
            return Ok(result);
        }
        let worker_ids = runner.waiting_workers(report);
        if !worker_ids.is_empty() {
            runner.emit(AgentEvent::BackgroundWait {
                session_id: runner.session_id(),
                shell_ids: Vec::new(),
                worker_ids,
            });
        }
        self.timed(wait).await
    }

    pub(super) async fn wait_for_shells(
        &mut self,
        runner: &AgentRunner,
        last_answer: bool,
        completed: Option<&crate::Message>,
    ) -> Result<(), AgentError> {
        self.final_join_started |= last_answer;
        if !self.enabled() || runner.pending_steers() != 0 || runner.is_cancelled() {
            return Ok(());
        }
        let session_id = runner.session_id();
        let shells = background_shells::global().list(session_id);
        let mut pending = Vec::new();
        for entry in &shells {
            if !self.joins(runner, entry) {
                continue;
            }
            if entry.completion().is_some() {
                if !last_answer {
                    return Ok(());
                }
            } else {
                pending.push(entry);
            }
        }
        if pending.is_empty() {
            return Ok(());
        }
        // Only an actual wait after a completed prose response establishes
        // prior output. Reserving a step after tools does not.
        if let (Some(held), Some(message)) = (&self.held, completed) {
            held.remember(&runner.config.store, message);
        }
        let worker = self.worker;
        let mut completions = pending
            .iter()
            .map(|entry| async move {
                let wait = entry.wait_for_completion();
                if let Some(deadline) = entry.deadline().filter(|_| worker) {
                    // The process supervisor owns the timeout. Bound only
                    // its subsequent termination and drain (as bash_kill
                    // does), so a lost supervisor cannot hold the parent.
                    tokio::time::timeout_at(deadline + Duration::from_secs(10), wait)
                        .await
                        .map_err(|_| AgentError::JobWaitTimeout)?;
                } else {
                    wait.await;
                }
                Ok::<_, AgentError>(())
            })
            .collect::<FuturesUnordered<_>>();
        let shell_ids = pending.iter().map(|entry| entry.id().to_owned()).collect();
        runner.emit(AgentEvent::BackgroundWait {
            session_id,
            shell_ids,
            worker_ids: Vec::new(),
        });
        // Wake on the first completion unless there is only one call
        // left to report every sibling. Claim nothing while waiting.
        self.timed(async {
            loop {
                tokio::select! {
                    biased;
                    _=runner.config.cancel.cancelled()=>break,
                    _=runner.steer.wait_for_input()=>break,
                    done=completions.next()=>{
                        if done.transpose()?.is_none() || !last_answer { break; }
                    },
                }
            }
            Ok(())
        })
        .await?
    }
}
