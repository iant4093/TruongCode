use super::*;

struct Launch(usize);

#[async_trait]
impl Tool for Launch {
    fn name(&self) -> &str {
        "launch"
    }
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "Start a simulated shell",
            json!({"type":"object","properties":{}}),
        )
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }
    fn is_read_only(&self) -> bool {
        true
    }
    async fn execute(&self, _: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        for _ in 0..self.0 {
            let entry = ShellEntry::new(
                ctx.session_id,
                ctx.workspace_root.clone(),
                "private command",
                None,
            )
            .with_origin(ctx.message_id);
            BackgroundShells::global()
                .register(Arc::new(entry))
                .unwrap();
        }
        Ok(ToolOutput::text("launched"))
    }
}

fn fixture(count: usize, limit: usize) -> Harness {
    let mut h = Harness::with_tools(
        vec![
            Script::chunks(tool_step("job", "launch", json!({}))),
            Script::text("Started the job."),
            Script::text("First result."),
            Script::text("Second result."),
        ],
        vec![Arc::new(Launch(count))],
        limit,
    );
    h.runner = h.runner.with_job_wait(Duration::from_secs(10));
    h
}

async fn wait(h: &mut Harness) -> Vec<Arc<ShellEntry>> {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let event = h.receiver.recv().await.unwrap();
            if let AgentEvent::BackgroundWait {
                session_id,
                shell_ids,
                worker_ids,
            } = &event
            {
                assert_eq!(*session_id, h.session_id);
                assert!(worker_ids.is_empty());
                assert!(!shell_ids.is_empty());
                assert!(!serde_json::to_string(&event).unwrap().contains("private"));
                return BackgroundShells::global()
                    .list(*session_id)
                    .into_iter()
                    .filter(|entry| shell_ids.contains(&entry.id().to_string()))
                    .collect();
            }
            assert!(
                !matches!(event, AgentEvent::TurnFinished { .. }),
                "{event:?}"
            );
        }
    })
    .await
    .unwrap()
}

#[tokio::test(start_paused = true)]
async fn foreground_only_wakes_for_this_prompts_jobs_and_keeps_one_session() {
    let mut h = fixture(2, 4);
    let old = h.register_shell("other process");
    let done = h.register_shell("other result");
    h.finish_entry(&done, "old output", 0);
    let runner = h.runner.clone();
    let task = tokio::spawn(async move { runner.run_turn("start both").await });
    let jobs = wait(&mut h).await;
    assert_eq!(jobs.len(), 2);
    assert_eq!(h.provider.requests().len(), 2);
    assert!(notice_texts(&h.provider.requests()[0]).is_empty());
    assert!(!done.notice_claimed());
    h.finish_entry(&old, "late unrelated output", 0);
    h.finish_entry(&jobs[1], "owned first", 0);
    let pending = wait(&mut h).await;
    assert_eq!(pending.len(), 1);
    assert!(Arc::ptr_eq(&jobs[0], &pending[0]));
    assert_eq!(h.provider.requests().len(), 3);
    assert_eq!(notice_texts(&h.provider.requests()[2]).len(), 1);
    h.finish_entry(&pending[0], "owned second", 0);
    let result = task.await.unwrap().unwrap();
    assert_eq!(result.reason, TurnStopReason::Completed);
    assert_eq!(result.steps, 4);
    assert_eq!(result.final_text.as_deref(), Some("Second result."));
    let calls = h.provider.requests();
    let messages = user_texts(&calls[3]);
    assert_eq!(messages[0], "start both");
    assert_eq!(messages.len(), 3);
    assert!(messages[1].contains("owned first") && messages[2].contains("owned second"));
    assert!(jobs.iter().all(|job| job.notice_claimed()));
    assert!(!old.notice_claimed() && !done.notice_claimed());
    assert_eq!(stored_notice_messages(&h.store, h.session_id).len(), 2);
    h.cleanup().await;
}

#[tokio::test(start_paused = true)]
async fn last_available_model_step_covers_all_siblings_and_timeout_is_shared() {
    for limit in [3, 4] {
        let mut h = fixture(2, limit);
        let runner = h.runner.clone();
        let task = tokio::spawn(async move { runner.run_turn("start both").await });
        let jobs = wait(&mut h).await;
        tokio::time::advance(Duration::from_secs(6)).await;
        h.finish_entry(&jobs[0], "first", 0);
        if limit == 3 {
            tokio::task::yield_now().await;
            assert_eq!(h.provider.requests().len(), 2);
            h.finish_entry(&jobs[1], "second", 0);
            let result = task.await.unwrap().unwrap();
            assert_eq!(result.steps, 3);
            assert_eq!(result.reason, TurnStopReason::Completed);
            assert_eq!(notice_texts(&h.provider.requests()[2]).len(), 2);
        } else {
            assert_eq!(wait(&mut h).await.len(), 1);
            tokio::time::advance(Duration::from_secs(5)).await;
            let result = tokio::time::timeout(Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                result,
                Err(opencode_core::agent::AgentError::JobWaitTimeout)
            ));
            assert_eq!(h.provider.requests().len(), 3);
            assert!(!jobs[1].notice_claimed());
            h.finish_entry(&jobs[1], "late", 0);
        }
        h.cleanup().await;
    }
}

#[tokio::test(start_paused = true)]
async fn cancel_and_exhaustion_do_not_consume_unreported_results() {
    for limit in [2, 4] {
        let mut h = fixture(1, limit);
        let runner = h.runner.clone();
        let task = tokio::spawn(async move { runner.run_turn("start").await });
        if limit == 4 {
            assert_eq!(wait(&mut h).await.len(), 1);
            h.runner.cancel();
        } else {
            assert_eq!(wait(&mut h).await.len(), 1);
            assert_eq!(h.provider.requests().len(), 1);
            h.runner.steer("answer right now").unwrap();
        }
        let result = task.await.unwrap().unwrap();
        let expected = if limit == 2 {
            TurnStopReason::MaxSteps
        } else {
            TurnStopReason::Cancelled
        };
        assert_eq!(result.reason, expected);
        assert_eq!(h.provider.requests().len(), 2);
        if limit == 2 {
            assert!(user_texts(&h.provider.requests()[1])
                .iter()
                .any(|msg| msg.contains("answer right now")));
        }
        let shells = BackgroundShells::global().list(h.session_id);
        assert_eq!(shells.len(), 1);
        h.finish_entry(&shells[0], "late result", 0);
        assert!(!shells[0].notice_claimed());
        assert!(stored_notice_messages(&h.store, h.session_id).is_empty());
        h.cleanup().await;
    }
}

#[tokio::test(start_paused = true)]
async fn shell_results_arrive_before_the_only_remaining_answer() {
    let mut h = fixture(1, 2);
    let runner = h.runner.clone();
    let task = tokio::spawn(async move { runner.run_turn("start").await });
    let jobs = wait(&mut h).await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(h.provider.requests().len(), 1);
    h.finish_entry(&jobs[0], "seen before last call", 0);
    let result = task.await.unwrap().unwrap();
    assert_eq!(result.steps, 2);
    assert_eq!(result.reason, TurnStopReason::Completed);
    assert_eq!(h.provider.requests().len(), 2);
    assert_eq!(notice_texts(&h.provider.requests()[1]).len(), 1);
    assert!(notice_texts(&h.provider.requests()[1])[0].contains("seen before last call"));
    h.cleanup().await;
}

#[tokio::test(start_paused = true)]
async fn explicit_claim_while_waiting_never_spends_another_model_step() {
    let mut h = fixture(1, 5);
    let runner = h.runner.clone();
    let task = tokio::spawn(async move { runner.run_turn("start").await });
    let jobs = wait(&mut h).await;
    h.finish_entry(&jobs[0], "collected elsewhere", 0);
    assert!(jobs[0].claim_notice());
    let outcome = task.await.unwrap().unwrap();
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(h.provider.requests().len(), 2);
    assert!(stored_notice_messages(&h.store, h.session_id).is_empty());
    h.cleanup().await;
}
