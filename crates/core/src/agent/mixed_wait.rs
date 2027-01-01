//! Wait for one result across the active turn's workers and this session's
//! background shells. Readiness futures never claim results. Only the chosen
//! branch can consume a worker or suppress a shell's completion notice.

use super::delegation::{Delegation, Job};
use crate::background_shells::{BackgroundNotice, BackgroundShells};
use crate::{PermissionAction, ToolContext, ToolError, ToolOutput};
use futures::{stream::FuturesUnordered, StreamExt};
use serde_json::json;
use std::{sync::Arc, time::Duration};

impl Delegation {
    pub(super) async fn wait_mixed(
        &self,
        ctx: &ToolContext,
        timeout_ms: u64,
    ) -> Result<ToolOutput, ToolError> {
        ctx.ensure_writable()?;
        if timeout_ms == 0 {
            return Err(ToolError::InvalidInput(
                "timeout_ms must be greater than 0".into(),
            ));
        }
        let (mut jobs, steer) = {
            let guard = self.lock();
            let turn = guard
                .as_ref()
                .filter(|turn| {
                    turn.parent == ctx.session_id && turn.workspace == ctx.workspace_root
                })
                .ok_or_else(|| {
                    ToolError::InvalidInput("No active parent turn in this workspace.".into())
                })?;
            (turn.jobs.clone(), turn.steer.clone())
        };

        let registry = BackgroundShells::global();
        let mut entries: Vec<_> = registry
            .list(ctx.session_id)
            .into_iter()
            .filter(|entry| entry.workspace_root() == ctx.workspace_root && !entry.notice_claimed())
            .collect();

        // Same authorization contract as bash_wait any. Nothing may be
        // claimed before *every* concrete target has been authorized.
        for entry in &entries {
            tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
                _ = steer.wait_for_input() => return Ok(interrupted()),
                result = ctx.check_permission(PermissionAction::Shell, format!("bash_wait {}", entry.id())) => result?,
            }
        }
        // Each waiter owns its handle. The approved candidates can then be
        // removed in completion order, independent of the wakeup order.
        let mut shells = entries
            .iter()
            .map(|entry| {
                let shell = Arc::clone(entry);
                async move { shell.wait_for_completion().await }
            })
            .collect::<FuturesUnordered<_>>();
        let mut workers = jobs
            .values()
            .cloned()
            .map(Job::ready)
            .collect::<FuturesUnordered<_>>();

        let timeout_ms = timeout_ms.min(120_000);
        let deadline = tokio::time::sleep(Duration::from_millis(timeout_ms));
        tokio::pin!(deadline);
        loop {
            // No timer reset if a concurrent waiter beats us to a result.
            tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
                _ = steer.wait_for_input() => return Ok(interrupted()),
                _ = &mut deadline => {
                    // Report only the approved snapshot. Other waiters may
                    // already have collected some of these jobs.
                    let guard = self.lock();
                    let threads = jobs.iter().filter_map(|(name, job)| {
                        let current = guard.as_ref()?.jobs.get(name)?;
                        current.progress.same_channel(&job.progress).then_some(name.as_str())
                    });
                    let shells = entries.iter()
                        .filter(|entry| !entry.notice_claimed())
                        .map(|entry| entry.id());
                    let pending = threads.chain(shells).collect::<Vec<_>>().join(", ");
                    let mut output = ToolOutput::text(format!(
                        "Wait timed out after {timeout_ms} ms. No job was claimed or stopped. Outstanding: {pending}"
                    ));
                    output.metadata = json!({"status":"running","timed_out":true,"timeout_ms":timeout_ms});
                    return Ok(output);
                }
                Some(_) = workers.next(), if !workers.is_empty() => {}
                Some(_) = shells.next(), if !shells.is_empty() => {}
                _ = std::future::ready(()), if workers.is_empty() && shells.is_empty() => {
                    let mut output = ToolOutput::text("No unclaimed background workers or shells in this session.");
                    output.metadata = json!({"status":"idle","timed_out":false});
                    return Ok(output);
                }
            }
            // The wakeup identifies readiness, not the winner. Several
            // items may already have finished during permission prompts.
            let worker = Job::oldest(&jobs);
            let shell = entries
                .iter()
                .enumerate()
                .filter_map(|(i, entry)| entry.completion().map(|done| (i, done.completed_at)))
                .min_by_key(|(_, at)| *at);
            if let Some((index, _)) =
                shell.filter(|(_, at)| worker.as_ref().is_none_or(|(_, time)| at < time))
            {
                let entry = entries.remove(index);
                // Never collect an evicted entry, even if another shell reused its ID.
                if registry
                    .find(ctx.session_id, &ctx.workspace_root, entry.id())
                    .is_some_and(|live| Arc::ptr_eq(&live, &entry))
                {
                    if let Some(notice) = entry.take_notice() {
                        return Ok(shell_output(notice));
                    }
                }
            } else if let Some((label, _)) = worker {
                if let Some(result) = self.collect_worker(&mut jobs, &label) {
                    return result;
                }
            }
        }
    }
}

fn interrupted() -> ToolOutput {
    ToolOutput::text("User input interrupted the wait. No job was claimed or stopped.")
}

fn shell_output(notice: BackgroundNotice) -> ToolOutput {
    let status = notice.status.as_str();
    let mut output = ToolOutput::text(format!(
        "Background shell {} · {status} · {} ms",
        notice.shell_id, notice.duration_ms
    ));
    if let Some(code) = notice.exit_code {
        output.content.push_str(&format!(" · exit code {code}"));
    }
    if let Some(signal) = notice.signal {
        output.content.push_str(&format!(" · signal {signal}"));
    }
    if notice.truncated {
        output
            .content
            .push_str("\nOutput truncated. Use bash_output with this shell ID to inspect more.");
    }
    if !notice.output_tail.is_empty() {
        output.content.push('\n');
        output.content.push_str(&notice.output_tail);
    }
    output.truncated = notice.truncated;
    output.metadata = json!({"shell_id":notice.shell_id,"status":status,"exit_code":notice.exit_code,"signal":notice.signal,"timed_out":false});
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{
        delegation::{Guard, State},
        steer::{SteerChannel, SteerTurnGuard},
        support::{NoopFileTracker, NoopSnapshotManager},
    };
    use crate::background_shells::{
        ShellCompletion, ShellEntry, ShellStatus, NOTICE_OUTPUT_TAIL_BYTES,
    };
    use crate::{
        AgentMode, EventBus, PermissionDecision, PermissionError, PermissionRequest,
        PermissionRequester,
    };
    use std::sync::Mutex;
    use tokio::sync::watch;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    #[derive(Default)]
    struct Permissions {
        seen: Mutex<Vec<String>>,
        deny: Mutex<String>,
    }

    #[async_trait::async_trait]
    impl PermissionRequester for Permissions {
        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            assert_eq!(request.action, PermissionAction::Shell);
            self.seen.lock().unwrap().push(request.target.clone());
            Ok(if request.target == *self.deny.lock().unwrap() {
                PermissionDecision::Deny
            } else {
                PermissionDecision::Allow
            })
        }
    }

    struct Harness {
        delegation: Delegation,
        ctx: ToolContext,
        permissions: Arc<Permissions>,
        steer: Arc<SteerChannel>,
        _guard: Guard,
        _accepting: SteerTurnGuard,
    }

    impl Harness {
        fn new() -> Self {
            let permissions = Arc::new(Permissions::default());
            let ctx = ToolContext {
                session_id: Uuid::new_v4(),
                message_id: Uuid::new_v4(),
                call_id: "mixed-wait".into(),
                workspace_root: "/work".into(),
                working_dir: "/work".into(),
                agent_mode: AgentMode::Build,
                cancel: CancellationToken::new(),
                file_tracker: Arc::new(NoopFileTracker),
                snapshots: Arc::new(NoopSnapshotManager),
                lsp_client: None,
                permission_requester: permissions.clone(),
                events: EventBus::default(),
            };
            let delegation = Delegation::default();
            let steer = Arc::new(SteerChannel::new());
            let guard = delegation.begin(ctx.session_id, ctx.workspace_root.clone(), steer.clone());
            let accepting = SteerTurnGuard::begin(steer.clone(), 10);
            Self {
                ctx,
                permissions,
                delegation,
                steer,
                _guard: guard,
                _accepting: accepting,
            }
        }

        fn worker(&self) -> watch::Sender<State> {
            self.delegation
                .register(
                    "audit",
                    &mut self.ctx.clone(),
                    "explore",
                    false,
                    false,
                    |_| Ok(()),
                )
                .unwrap()
                .1
        }

        fn shell(&self, root: &str) -> Arc<ShellEntry> {
            let entry = Arc::new(ShellEntry::new(
                self.ctx.session_id,
                root,
                "echo test",
                None,
            ));
            BackgroundShells::global().register(entry.clone()).unwrap();
            entry
        }

        async fn wait(&self) -> Result<ToolOutput, ToolError> {
            self.delegation.wait_mixed(&self.ctx, 2000).await
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let registry = BackgroundShells::global();
            for entry in registry.list(self.ctx.session_id) {
                finish(&entry);
            }
            registry.remove_finished(self.ctx.session_id);
        }
    }

    fn finish(shell: &ShellEntry) {
        shell.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(23),
            signal: None,
            completed_at: shell.started_at() + 42,
        });
    }

    #[tokio::test]
    async fn worker_wins_then_one_redacted_shell_notice_survives() {
        let h = Harness::new();
        let worker = h.worker();
        let shell = h.shell("/work");
        let wait = h.wait();
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        worker.send_replace(State::done(Ok(ToolOutput::text("finding"))));
        let result = wait.await.unwrap();
        assert_eq!(result.content, "Explore thread audit\nfinding");
        assert!(!shell.notice_claimed());
        assert!(h.delegation.inventory(&h.ctx).is_empty());

        shell.set_redaction_values(vec!["sensitive-fragment".into()]);
        shell.append_output(b"sensitive-fragment");
        shell.append_output(&vec![b'x'; NOTICE_OUTPUT_TAIL_BYTES - 9]);
        finish(&shell);
        let notices = BackgroundShells::global().take_pending_notices(h.ctx.session_id);
        assert_eq!(notices.len(), 1);
        assert!(notices[0].truncated);
        assert!(!notices[0].output_tail.contains("fragment"));
        assert!(notices[0].output_tail.len() <= NOTICE_OUTPUT_TAIL_BYTES);
        assert_eq!(h.wait().await.unwrap().metadata["status"], "idle");
    }

    #[tokio::test]
    async fn shell_wins_and_worker_stays_collectable() {
        let h = Harness::new();
        let worker = h.worker();
        let shell = h.shell("/work");
        let wait = h.wait();
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        shell.set_redaction_values(vec!["secret-data".into()]);
        shell.append_output(b"shell marker secret-data");
        finish(&shell);
        let result = wait.await.unwrap();
        assert_eq!(result.metadata["shell_id"], shell.id());
        assert!(result.content.contains("exit code 23"));
        assert!(result.content.contains("shell marker ***"));
        assert!(!result.content.contains("secret-data"));
        assert!(shell.notice_claimed());
        assert!(BackgroundShells::global()
            .take_pending_notices(h.ctx.session_id)
            .is_empty());
        worker.send_replace(State::done(Ok(ToolOutput::text("still here"))));
        assert!(h
            .delegation
            .wait_any(&h.ctx)
            .await
            .unwrap()
            .content
            .contains("still here"));
    }

    #[tokio::test]
    async fn completed_workers_and_shells_are_claimed_oldest_first() {
        let h = Harness::new();
        let last = h.worker();
        let (_, first, _) = h
            .delegation
            .register("zeta", &mut h.ctx.clone(), "explore", false, false, |_| {
                Ok(())
            })
            .unwrap();
        let shell = h.shell("/work");
        shell.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: shell.started_at() + 10,
        });
        let answer = |order, summary| State::Done {
            at: shell.started_at() + 20,
            order,
            held: None,
            result: Ok(ToolOutput::text(summary)),
        };
        first.send_replace(answer(1, "first"));
        last.send_replace(answer(2, "last"));
        assert_eq!(h.wait().await.unwrap().metadata["shell_id"], shell.id());
        assert_eq!(
            h.wait().await.unwrap().content,
            "Explore thread zeta\nfirst"
        );
        assert_eq!(
            h.wait().await.unwrap().content,
            "Explore thread audit\nlast"
        );
        assert_eq!(h.wait().await.unwrap().metadata["status"], "idle");
    }

    #[tokio::test]
    async fn concurrent_mixed_waiters_cannot_duplicate_or_lose_simultaneous_completions() {
        let h = Harness::new();
        let worker = h.worker();
        let shell = h.shell("/work");
        let first = h.wait();
        let second = h.wait();
        tokio::pin!(first, second);
        assert!(futures::poll!(&mut first).is_pending());
        assert!(futures::poll!(&mut second).is_pending());
        worker.send_replace(State::done(Ok(ToolOutput::text("only worker"))));
        finish(&shell);
        let (one, two) = tokio::join!(first, second);
        let results = [one.unwrap().content, two.unwrap().content];
        assert_eq!(
            results.iter().filter(|s| s.contains("only worker")).count(),
            1
        );
        assert_eq!(results.iter().filter(|s| s.contains(shell.id())).count(), 1);
        assert_eq!(h.wait().await.unwrap().metadata["status"], "idle");
    }

    #[tokio::test]
    async fn mixed_wait_authorizes_every_owned_shell_before_claiming_any_result() {
        let h = Harness::new();
        let other = Harness::new();
        let foreign = other.shell("/work");
        let outside = h.shell("/elsewhere");
        let first = h.shell("/work");
        let denied = h.shell("/work");
        for shell in [&first, &denied, &foreign, &outside] {
            finish(shell);
        }
        let worker = h.worker();
        worker.send_replace(State::done(Ok(ToolOutput::text("pending"))));
        let blocked = format!("bash_wait {}", denied.id());
        *h.permissions.deny.lock().unwrap() = blocked.clone();
        assert!(
            matches!(h.wait().await,Err(ToolError::PermissionDenied{target,..}) if target==blocked)
        );
        assert_eq!(
            *h.permissions.seen.lock().unwrap(),
            [format!("bash_wait {}", first.id()), blocked]
        );
        for shell in [&first, &denied, &foreign, &outside] {
            assert!(!shell.notice_claimed());
        }
        assert_eq!(h.delegation.inventory(&h.ctx).len(), 1);

        let mut ctx = h.ctx.clone();
        ctx.agent_mode = AgentMode::Plan;
        assert!(h.delegation.wait_mixed(&ctx, 10).await.is_err());
        ctx.agent_mode = AgentMode::Build;
        ctx.workspace_root = "/elsewhere".into();
        assert!(h.delegation.wait_mixed(&ctx, 10).await.is_err());
        assert!(h.delegation.wait_mixed(&other.ctx, 10).await.is_err());
        assert!(h.delegation.wait_mixed(&h.ctx, 0).await.is_err());
        assert_eq!(h.permissions.seen.lock().unwrap().len(), 2);
        assert!(other.permissions.seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn mixed_wait_ignores_new_shells_while_permission_is_pending() {
        #[derive(Default)]
        struct Gate(tokio::sync::Notify);

        #[async_trait::async_trait]
        impl PermissionRequester for Gate {
            async fn request(
                &self,
                _: PermissionRequest,
            ) -> Result<PermissionDecision, PermissionError> {
                self.0.notified().await;
                Ok(PermissionDecision::Allow)
            }
        }

        let mut h = Harness::new();
        let gate = Arc::new(Gate::default());
        h.ctx.permission_requester = gate.clone();
        let first = h.shell("/work");
        let wait = h.wait();
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        let second = h.shell("/work");
        finish(&second);
        gate.0.notify_one();
        assert!(futures::poll!(&mut wait).is_pending());
        finish(&first);
        assert_eq!(wait.await.unwrap().metadata["shell_id"], first.id());
        assert!(!second.notice_claimed());

        let next = h.wait();
        tokio::pin!(next);
        assert!(futures::poll!(&mut next).is_pending());
        h.steer.submit("stop waiting").unwrap();
        assert!(next.await.unwrap().content.contains("interrupted"));
        assert!(!second.notice_claimed());
    }

    #[tokio::test]
    async fn timeout_steer_and_cancel_leave_both_results_pending() {
        let h = Harness::new();
        let worker = h.worker();
        let shell = h.shell("/work");
        let timeout = h.delegation.wait_mixed(&h.ctx, 1).await.unwrap();
        assert_eq!(timeout.metadata["timed_out"], true);
        assert!(timeout.content.contains("audit"));
        assert!(timeout.content.contains(shell.id()));
        let waiting = h.wait();
        tokio::pin!(waiting);
        assert!(futures::poll!(&mut waiting).is_pending());
        h.steer.submit("new message").unwrap();
        finish(&shell);
        worker.send_replace(State::done(Ok(ToolOutput::text("keep this"))));
        assert!(waiting.await.unwrap().content.contains("interrupted"));
        assert_eq!(h.steer.with(|state| state.take_pending()).len(), 1);
        h.ctx.cancel.cancel();
        assert!(matches!(h.wait().await, Err(ToolError::Cancelled)));
        assert!(!shell.notice_claimed());
        assert_eq!(h.delegation.inventory(&h.ctx).len(), 1);
    }
}
