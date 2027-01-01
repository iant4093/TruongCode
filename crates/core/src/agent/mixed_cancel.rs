//! Stop selected background work in the active parent turn. Capture each
//! handle before permission prompts so a recycled thread name can never be
//! mistaken for a job the user approved stopping.

use super::delegation::{Delegation, Job, State};
use crate::background_shells::{BackgroundShells, KillReason, ShellEntry, ShellStatus};
use crate::{PermissionAction, ToolContext, ToolError, ToolOutput};
use std::{collections::HashSet, sync::Arc, time::Duration};
use tokio::time::{timeout_at, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Id<'a> {
    Worker(&'a str),
    Shell(&'a str),
}

fn shell_id(value: &str) -> bool {
    value.strip_prefix("sh_").is_some_and(|id| {
        id.len() == 8
            && id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

fn parse(input: &str) -> Result<Id<'_>, ToolError> {
    let name = input.strip_prefix("thread:").unwrap_or(input);
    let shell = input.strip_prefix("shell:").unwrap_or(input);
    if shell_id(shell) {
        return Ok(Id::Shell(shell));
    }
    if !(1..=48).contains(&name.len())
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(ToolError::InvalidArguments(
            "Use a thread name or a shell id returned by bash.".into(),
        ));
    }
    Ok(Id::Worker(name))
}

fn unavailable() -> ToolError {
    ToolError::InvalidInput(
        "A selected job is unavailable in this session. No work was stopped.".into(),
    )
}

enum Work<'a> {
    Worker(&'a str, Job),
    Idle(&'a str, uuid::Uuid),
    Shell(Arc<ShellEntry>),
}

impl Work<'_> {
    fn target(&self) -> (PermissionAction, String) {
        match self {
            Self::Worker(name, _) | Self::Idle(name, _) => {
                (PermissionAction::Subagent, format!("cancel {name}"))
            }
            Self::Shell(shell) => (PermissionAction::Shell, format!("bash_kill {}", shell.id())),
        }
    }

    // No awaits between requests. Give all supervisors the same grace period.
    fn request(&self) -> bool {
        match self {
            Self::Worker(_, job) => {
                // Do not race the publisher between observing a running job
                // and requesting its cancellation. Closed senders can leave
                // an obsolete Starting or Running value behind.
                let state = job.progress.borrow();
                if job.cancel.is_cancelled()
                    || job.progress.has_changed().is_err()
                    || matches!(*state, State::Finishing | State::Done { .. })
                {
                    return false;
                }
                job.cancel.cancel();
                true
            }
            Self::Idle(..) => false,
            Self::Shell(shell) => shell.request_kill(KillReason::Killed),
        }
    }

    // Inspect notice ownership without consuming any report. A failed
    // cancellation must not steal a completion from wait or auto-resume.
    fn unchanged(&self, label: &str) -> String {
        match self {
            Self::Idle(..) => format!("{label} is already idle."),
            Self::Shell(shell) if shell.completion().is_some() => {
                if shell.notice_claimed() {
                    format!("{label} is already idle.")
                } else {
                    format!("Already finished {label}. Its completion notice is pending.")
                }
            }
            Self::Worker(_, job)
                if matches!(
                    *job.progress.borrow(),
                    State::Done { .. } | State::Finishing
                ) || job.progress.has_changed().is_err() =>
            {
                format!("Already finished {label}.")
            }
            _ => format!("Already stopping {label}."),
        }
    }

    async fn status(self, requested: bool, deadline: Instant, owner: &Delegation) -> String {
        let label = match &self {
            Self::Worker(name, _) => format!("thread {name}"),
            Self::Idle(name, _) => format!("Thread {name}"),
            Self::Shell(shell) => format!("shell {}", shell.id()),
        };
        if !requested {
            return self.unchanged(&label);
        }
        let settled = match &self {
            Self::Worker(name, job) => timeout_at(deadline, job.result()).await.map(|result| {
                matches!(result, Err(ToolError::Cancelled)) && owner.claim(name, job).is_ok()
            }),
            Self::Idle(..) => Ok(false),
            Self::Shell(shell) => timeout_at(deadline, shell.wait_for_completion())
                .await
                .map(|done| done.status == ShellStatus::Killed && shell.claim_notice()),
        };
        match settled {
            Ok(true) => {
                let summary = format!("Cancelled {label}.");
                if let Self::Worker(_, job) = &self {
                    if let Some(text) = job.take_prior() {
                        // A worker's prose must not supply a second status
                        // line in a mixed acknowledgement.
                        return format!(
                            "{summary} Partial worker output: {}",
                            serde_json::Value::String(text)
                        );
                    }
                }
                summary
            }
            Ok(false) => self.unchanged(&label),
            Err(_) => {
                format!("Requested cancellation of {label}. The final result is still pending.")
            }
        }
    }
}

impl Delegation {
    pub(super) async fn cancel_one(
        &self,
        ctx: &ToolContext,
        label: &str,
        job: Job,
    ) -> Result<ToolOutput, ToolError> {
        let work = Work::Worker(label, job);
        let requested = work.request();
        let deadline = Instant::now() + Duration::from_secs(4);
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
            result = work.status(requested, deadline, self) => Ok(ToolOutput::text(result)),
        }
    }

    pub(super) async fn cancel_mixed(
        &self,
        ctx: &ToolContext,
        ids: &[String],
        shell_kill: bool,
    ) -> Result<ToolOutput, ToolError> {
        ctx.ensure_writable()?;
        if !(1..=16).contains(&ids.len()) {
            return Err(ToolError::InvalidArguments(
                "Select between 1 and 16 jobs.".into(),
            ));
        }
        let (jobs, idle) = self
            .lock()
            .as_ref()
            .filter(|turn| turn.parent == ctx.session_id && turn.workspace == ctx.workspace_root)
            .map(|turn| (turn.jobs.clone(), turn.idle.clone()))
            .ok_or_else(unavailable)?;
        let mut selected = Vec::new();
        let mut seen = HashSet::new();
        let registry = BackgroundShells::global();
        for input in ids {
            let id = parse(input)?;
            if matches!(id, Id::Shell(_))
                && (jobs.contains_key(input) || idle.iter().any(|(name, _)| name == input))
            {
                return Err(ToolError::InvalidArguments(
                    "This ID is ambiguous. Prefix it with thread: or shell:.".into(),
                ));
            }
            if !seen.insert(id) {
                continue;
            }
            selected.push(match id {
                Id::Worker(name) => {
                    if let Some(job) = jobs.get(name) {
                        Work::Worker(name, job.clone())
                    } else {
                        let (_, generation) = idle
                            .iter()
                            .find(|(label, _)| label == name)
                            .ok_or_else(unavailable)?;
                        Work::Idle(name, *generation)
                    }
                }
                Id::Shell(id) if shell_kill => Work::Shell(
                    registry
                        .find(ctx.session_id, &ctx.workspace_root, id)
                        .ok_or_else(unavailable)?,
                ),
                Id::Shell(_) => {
                    return Err(ToolError::InvalidInput(
                        "Stopping shells requires bash_kill.".into(),
                    ))
                }
            });
        }
        for work in &selected {
            let (action, target) = work.target();
            tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
                result = ctx.check_permission(action, target) => result?,
            }
        }
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }

        // Revalidate after all decisions. A parallel wait can claim a job,
        // or a user can replace the selected session while we await consent.
        {
            let active = self.lock();
            let turn = active
                .as_ref()
                .filter(|turn| {
                    turn.parent == ctx.session_id && turn.workspace == ctx.workspace_root
                })
                .ok_or_else(unavailable)?;
            for work in &selected {
                if let Work::Idle(name, generation) = work {
                    if !turn
                        .idle
                        .iter()
                        .any(|(label, id)| label == name && id == generation)
                    {
                        return Err(unavailable());
                    }
                }
                if let Work::Worker(name, job) = work {
                    if turn
                        .jobs
                        .get(*name)
                        .is_none_or(|now| !now.progress.same_channel(&job.progress))
                    {
                        return Err(unavailable());
                    }
                }
            }
        }
        for work in &selected {
            if let Work::Shell(shell) = work {
                if registry
                    .find(ctx.session_id, &ctx.workspace_root, shell.id())
                    .is_none_or(|now| !Arc::ptr_eq(&now, shell))
                {
                    return Err(unavailable());
                }
            }
        }

        let deadline = Instant::now() + Duration::from_secs(4);
        let waits = selected
            .into_iter()
            .map(|work| {
                let requested = work.request();
                work.status(requested, deadline, self)
            })
            .collect::<Vec<_>>();
        let results = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
            results = futures::future::join_all(waits) => results,
        };
        Ok(ToolOutput::text(results.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{
        delegation::Guard,
        steer::SteerChannel,
        support::{NoopFileTracker, NoopSnapshotManager},
    };
    use crate::background_shells::ShellCompletion;
    use crate::{
        AgentMode, EventBus, PermissionDecision, PermissionError, PermissionRequest,
        PermissionRequester,
    };
    use std::sync::Mutex;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    #[derive(Default)]
    struct Policy {
        targets: Mutex<Vec<(PermissionAction, String)>>,
        deny: Mutex<Option<String>>,
    }

    #[async_trait::async_trait]
    impl PermissionRequester for Policy {
        async fn request(
            &self,
            req: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            self.targets
                .lock()
                .unwrap()
                .push((req.action, req.target.clone()));
            Ok(
                if self.deny.lock().unwrap().as_deref() == Some(req.target.as_str()) {
                    PermissionDecision::Deny
                } else {
                    PermissionDecision::Allow
                },
            )
        }
    }

    struct Fixture {
        controller: Delegation,
        ctx: ToolContext,
        policy: Arc<Policy>,
        _guard: Guard,
    }

    impl Fixture {
        fn new() -> Self {
            let policy = Arc::new(Policy::default());
            let ctx = ToolContext {
                session_id: Uuid::new_v4(),
                message_id: Uuid::new_v4(),
                call_id: "stop".into(),
                workspace_root: "/here".into(),
                working_dir: "/here".into(),
                agent_mode: AgentMode::Build,
                cancel: CancellationToken::new(),
                file_tracker: Arc::new(NoopFileTracker),
                snapshots: Arc::new(NoopSnapshotManager),
                lsp_client: None,
                permission_requester: policy.clone(),
                events: EventBus::default(),
            };
            let controller = Delegation::default();
            let guard = controller.begin(
                ctx.session_id,
                ctx.workspace_root.clone(),
                Arc::new(SteerChannel::new()),
            );
            Self {
                controller,
                ctx,
                policy,
                _guard: guard,
            }
        }
        fn job(&self, label: &str) -> (CancellationToken, tokio::sync::watch::Sender<State>) {
            let mut ctx = self.ctx.clone();
            let (_, state, _) = self
                .controller
                .register(label, &mut ctx, "explore", false, false, |_| Ok(()))
                .unwrap();
            (ctx.cancel, state)
        }
        fn shell(&self, root: &str) -> Arc<ShellEntry> {
            let shell = Arc::new(ShellEntry::new(
                self.ctx.session_id,
                root,
                "never executed",
                None,
            ));
            BackgroundShells::global().register(shell.clone()).unwrap();
            shell
        }
    }

    fn finish(shell: &ShellEntry, status: ShellStatus) {
        shell.finish(ShellCompletion {
            status,
            exit_code: None,
            signal: None,
            completed_at: shell.started_at() + 5,
        });
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let registry = BackgroundShells::global();
            for shell in registry.list(self.ctx.session_id) {
                if shell.status().is_running() {
                    finish(&shell, ShellStatus::Exited);
                }
            }
            registry.remove_finished(self.ctx.session_id);
        }
    }

    #[tokio::test]
    async fn request_all_stops_before_reaping_and_claim_only_cancellations() {
        let f = Fixture::new();
        let (worker, tx) = f.job("review");
        let shell = f.shell("/here");
        let completed = f.shell("/here");
        finish(&completed, ShellStatus::Exited);
        let ids = [
            "review".to_owned(),
            shell.id().to_owned(),
            format!("shell:{}", shell.id()),
            completed.id().to_owned(),
        ];
        let control = f.controller.cancel_mixed(&f.ctx, &ids, true);
        tokio::pin!(control);
        assert!(futures::poll!(&mut control).is_pending());
        assert!(worker.is_cancelled());
        assert_eq!(shell.kill_reason(), Some(KillReason::Killed));
        assert!(!shell.notice_claimed());
        tx.send_replace(State::done(Err(ToolError::Cancelled)));
        finish(&shell, ShellStatus::Killed);
        let output = control.await.unwrap();
        assert!(output.content.contains("Cancelled thread review."));
        assert!(output
            .content
            .contains(&format!("Cancelled shell {}.", shell.id())));
        assert_eq!(output.content.lines().count(), 3);
        assert!(shell.notice_claimed());
        assert!(!completed.notice_claimed());
        assert!(f.controller.inventory(&f.ctx).is_empty());
        assert_eq!(
            f.policy.targets.lock().unwrap().as_slice(),
            &[
                (PermissionAction::Subagent, "cancel review".into()),
                (PermissionAction::Shell, format!("bash_kill {}", shell.id())),
                (
                    PermissionAction::Shell,
                    format!("bash_kill {}", completed.id())
                ),
            ]
        );
    }

    #[tokio::test]
    async fn cancellation_racing_failure_cannot_claim_an_error_which_says_cancelled() {
        let f = Fixture::new();
        let (token, state) = f.job("review");
        let ids = ["review".to_owned()];
        let control = f.controller.cancel_mixed(&f.ctx, &ids, true);
        tokio::pin!(control);
        assert!(futures::poll!(&mut control).is_pending());
        assert!(token.is_cancelled());
        state.send_replace(State::done(Err(ToolError::Other("cancelled".into()))));
        assert!(control.await.unwrap().content.contains("Already finished"));
        assert_eq!(
            f.controller.wait_any(&f.ctx).await.unwrap_err().to_string(),
            "Thread review: cancelled"
        );
        assert!(f.controller.inventory(&f.ctx).is_empty());
    }

    #[tokio::test]
    async fn denied_late_permission_unavailable_job_and_plan_are_side_effect_free() {
        let f = Fixture::new();
        let (worker, _tx) = f.job("review");
        let shell = f.shell("/here");
        let other = Fixture::new();
        let wrong_session = other.shell("/here");
        let wrong_workspace = f.shell("/other");
        for other_id in [
            wrong_session.id(),
            wrong_workspace.id(),
            "../escape",
            "missing",
        ] {
            let ids = [
                "review".to_owned(),
                shell.id().to_owned(),
                other_id.to_owned(),
            ];
            assert!(f.controller.cancel_mixed(&f.ctx, &ids, true).await.is_err());
        }
        let ids = ["review".to_owned(), shell.id().to_owned()];
        let mut plan = f.ctx.clone();
        plan.agent_mode = AgentMode::Plan;
        assert!(f.controller.cancel_mixed(&plan, &ids, true).await.is_err());
        assert!(f
            .controller
            .cancel_mixed(&f.ctx, &ids, false)
            .await
            .is_err());
        assert!(f.controller.cancel_mixed(&f.ctx, &[], true).await.is_err());
        assert!(f
            .controller
            .cancel_mixed(&f.ctx, &vec!["review".to_string(); 17], true)
            .await
            .is_err());
        assert!(f.policy.targets.lock().unwrap().is_empty());
        *f.policy.deny.lock().unwrap() = Some(format!("bash_kill {}", shell.id()));
        assert!(matches!(
            f.controller.cancel_mixed(&f.ctx, &ids, true).await,
            Err(ToolError::PermissionDenied { .. })
        ));
        assert!(!worker.is_cancelled());
        assert!(shell.kill_reason().is_none());
        assert!(wrong_session.kill_reason().is_none());
        assert!(wrong_workspace.kill_reason().is_none());
    }

    #[tokio::test]
    async fn finished_pending_idle_and_stopping_are_distinct_without_consuming_a_result() {
        let f = Fixture::new();
        let (waiting, tx) = f.job("waiting");
        let (stopping, _holder) = f.job("stopping");
        stopping.cancel();
        tx.send_replace(State::done(Ok(ToolOutput::text("private answer"))));
        let ready = f.shell("/here");
        finish(&ready, ShellStatus::Exited);
        let stopping_shell = f.shell("/here");
        assert!(stopping_shell.request_kill(KillReason::Killed));
        let ids = [
            "waiting".to_owned(),
            "stopping".to_owned(),
            ready.id().to_owned(),
            stopping_shell.id().to_owned(),
        ];
        let output = f
            .controller
            .cancel_mixed(&f.ctx, &ids, true)
            .await
            .unwrap()
            .content;
        assert!(output.contains("Already finished thread waiting."));
        assert!(output.contains("Already stopping thread stopping."));
        assert!(output.contains(&format!(
            "Already finished shell {}. Its completion notice is pending.",
            ready.id()
        )));
        assert!(output.contains(&format!("Already stopping shell {}.", stopping_shell.id())));
        assert!(
            !output.contains("private answer")
                && !waiting.is_cancelled()
                && !ready.notice_claimed()
        );
        assert!(ready.claim_notice());
        assert!(f
            .controller
            .wait_any(&f.ctx)
            .await
            .unwrap()
            .content
            .contains("private answer"));
        let output = f
            .controller
            .cancel_mixed(&f.ctx, &ids, true)
            .await
            .unwrap()
            .content;
        assert!(output.contains("Thread waiting is already idle."));
        assert!(output.contains(&format!("shell {} is already idle.", ready.id())));
        assert!(!output.contains("private answer") && !output.contains("pending"));
    }

    #[tokio::test]
    async fn idle_worker_is_turn_local_and_never_authorizes_cancelling_a_replacement() {
        use crate::agent::delegation::Action;
        let f = Fixture::new();
        let (token, tx) = f.job("inspect");
        let ids = ["inspect".to_owned()];
        let cancel = f.controller.cancel_mixed(&f.ctx, &ids, true);
        tokio::pin!(cancel);
        assert!(futures::poll!(&mut cancel).is_pending());
        assert!(token.is_cancelled());
        tx.send_replace(State::done(Err(ToolError::Cancelled)));
        assert_eq!(cancel.await.unwrap().content, "Cancelled thread inspect.");
        assert_eq!(
            f.controller
                .control(&f.ctx, "inspect", None, Action::Cancel, "")
                .await
                .unwrap()
                .content,
            "Thread inspect is already idle."
        );
        assert!(f
            .controller
            .control(&f.ctx, "inspect", None, Action::Wait, "")
            .await
            .is_err());
        let other = Fixture::new();
        assert!(other
            .controller
            .cancel_mixed(&other.ctx, &ids, true)
            .await
            .is_err());
        let mut wrong = f.ctx.clone();
        wrong.workspace_root = "/elsewhere".into();
        assert!(f.controller.cancel_mixed(&wrong, &ids, true).await.is_err());

        struct YieldOnce;
        #[async_trait::async_trait]
        impl PermissionRequester for YieldOnce {
            async fn request(
                &self,
                _: PermissionRequest,
            ) -> Result<PermissionDecision, PermissionError> {
                tokio::task::yield_now().await;
                Ok(PermissionDecision::Allow)
            }
        }
        let mut ctx = f.ctx.clone();
        ctx.permission_requester = Arc::new(YieldOnce);
        let sibling = f.shell("/here");
        let mixed = ["inspect".to_owned(), sibling.id().to_owned()];
        let attempt = f.controller.cancel_mixed(&ctx, &mixed, true);
        tokio::pin!(attempt);
        assert!(futures::poll!(&mut attempt).is_pending());
        let (replacement, _new) = f.job("inspect");
        assert!(attempt.await.is_err());
        assert!(!replacement.is_cancelled());
        assert!(sibling.kill_reason().is_none());
    }

    #[tokio::test]
    async fn collected_idle_history_is_bounded_and_reused_names_use_new_generations() {
        let f = Fixture::new();
        for n in 0..34 {
            let (_worker, tx) = f.job(&format!("job{n}"));
            tx.send_replace(State::done(Ok(ToolOutput::text("answer"))));
            f.controller.wait_any(&f.ctx).await.unwrap();
        }
        assert!(f
            .controller
            .cancel_mixed(&f.ctx, &["job0".into()], true)
            .await
            .is_err());
        assert_eq!(
            f.controller
                .cancel_mixed(&f.ctx, &["job33".into()], true)
                .await
                .unwrap()
                .content,
            "Thread job33 is already idle."
        );
        let (worker, tx) = f.job("job33");
        let ids = ["job33".to_owned()];
        let next = f.controller.cancel_mixed(&f.ctx, &ids, true);
        tokio::pin!(next);
        assert!(futures::poll!(&mut next).is_pending());
        assert!(worker.is_cancelled());
        tx.send_replace(State::done(Err(ToolError::Cancelled)));
        assert_eq!(next.await.unwrap().content, "Cancelled thread job33.");
    }

    #[tokio::test]
    async fn a_reused_label_cannot_hide_a_shell_or_drop_a_ready_answer() {
        let f = Fixture::new();
        let shell = f.shell("/here");
        let (worker, tx) = f.job(shell.id());
        let ids = [shell.id().to_owned()];
        assert!(f.controller.cancel_mixed(&f.ctx, &ids, true).await.is_err());
        assert!(shell.kill_reason().is_none());
        assert!(!worker.is_cancelled());
        tx.send_replace(State::done(Ok(ToolOutput::text("complete"))));
        let ids = [format!("thread:{}", shell.id())];
        let result = f.controller.cancel_mixed(&f.ctx, &ids, true).await.unwrap();
        assert!(result.content.contains("Already finished"));
        assert!(!worker.is_cancelled());
        assert!(f
            .controller
            .wait_any(&f.ctx)
            .await
            .unwrap()
            .content
            .contains("complete"));
    }
}
