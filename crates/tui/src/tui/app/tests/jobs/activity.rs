use super::*;

#[tokio::test]
async fn activity_terminals_key_needs_a_current_idle_visible_list_even_without_mouse_capture() {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    for jobs in [false, true] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config(ALLOW);
        let mut host = test_host(&fixture).await;
        host.state.view.mouse_capture = false;
        submit_draft(&mut host, if jobs { "/jobs" } else { "/workers" }).await;
        settle(&mut host).await;
        host.state.composer.set_text("preserved draft");
        let f2 = KeyCode::F(2);
        key(&mut host, f2).await;
        assert!(!host.state.terminals.private());
        assert!(fork_picker::draw(&mut host, 32, 9).contains("Enlarge"));
        key(&mut host, f2).await;
        assert!(!host.state.terminals.private());
        assert!(screen(&mut host).contains("F2 Terminals"));
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                f2,
                KeyModifiers::NONE,
                kind,
            )))
            .await;
            assert!(!host.state.terminals.private());
        }
        host.handle_terminal_event(Event::Key(KeyEvent::new(f2, KeyModifiers::SHIFT)))
            .await;
        assert!(!host.state.terminals.private());
        let changed = ratatui::layout::Size::new(105, 26);
        match &mut host.state.overlay {
            Overlay::Workers(menu) => menu.check_terminal_screen(changed),
            Overlay::Jobs(menu) => menu.check_screen(changed),
            _ => panic!("activity list lost"),
        }
        key(&mut host, f2).await;
        assert!(!host.state.terminals.private());
        assert!(screen(&mut host).contains("F2 Terminals"));
        host.handle_terminal_event(Event::FocusLost).await;
        assert!(!screen(&mut host).contains("F2 Terminals"));
        host.handle_terminal_event(Event::FocusGained).await;
        key(&mut host, f2).await;
        assert!(!host.state.terminals.private());
        assert!(screen(&mut host).contains("F2 Terminals"));
        host.handle_terminal_event(Event::Resize(106, 26)).await;
        key(&mut host, f2).await;
        assert!(!host.state.terminals.private());
        assert!(screen(&mut host).contains("F2 Terminals"));
        key(&mut host, f2).await;
        let menu = screen(&mut host);
        assert!(
            menu.contains("Local terminals") && menu.contains("› + New terminal"),
            "{menu}"
        );
        assert!(!menu.contains("Type OPEN") && !menu.contains("preserved draft"));
        assert_eq!(host.state.composer.text(), "preserved draft");
        assert!(!host.state.busy);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn activity_terminals_key_stays_out_of_modal_idle_transitions_and_other_owners() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    let worker = saved_session(&host, "worker", Some(id));
    let job = register(id, host.runtime.workspace_root.clone());
    job.append_output(b"inspected\n");
    submit_draft(&mut host, "/workers").await;
    assert!(screen(&mut host).contains("F2 Terminals"));
    key(&mut host, KeyCode::Tab).await;
    assert!(!screen(&mut host).contains("F2 Terminals"));
    key(&mut host, KeyCode::F(2)).await;
    assert!(matches!(&host.state.overlay, Overlay::Workers(menu) if menu.details.is_some()));
    key(&mut host, KeyCode::Esc).await;
    for jobs in [false, true] {
        assert!(screen(&mut host).contains("F2 Terminals"));
        host.state.busy = true;
        assert!(!host.state.activity_terminal_ready());
        host.state.busy = false;
        host.state.worker_parent = Some(worker.id);
        assert!(!host.state.activity_terminal_ready());
        host.state.worker_parent = None;
        host.state.session_id = Some(worker.id);
        assert!(!host.state.activity_terminal_ready());
        host.state.session_id = Some(id);
        host.state.view.hide_tool_details = true;
        assert!(!screen(&mut host).contains("F2 Terminals"));
        key(&mut host, KeyCode::F(2)).await;
        assert!(!host.state.terminals.private());
        host.state.view.hide_tool_details = false;
        assert!(screen(&mut host).contains("F2 Terminals"));
        if !jobs {
            key(&mut host, KeyCode::Right).await;
            settle(&mut host).await;
        }
    }
    key(&mut host, KeyCode::Enter).await;
    settle(&mut host).await;
    let output = screen(&mut host);
    assert!(output.contains("inspected") && !output.contains("F2 Terminals"));
    key(&mut host, KeyCode::F(2)).await;
    assert!(panel(&host).output.is_some());
    key(&mut host, KeyCode::Esc).await;
    assert!(screen(&mut host).contains("F2 Terminals"));
    ctrl(&mut host, 'd').await;
    assert!(panel(&host).confirm.is_some());
    assert!(!screen(&mut host).contains("F2 Terminals"));
    key(&mut host, KeyCode::F(2)).await;
    assert!(!host.state.terminals.private() && job.kill_reason().is_none());
    assert_eq!(host.session_id, id);
    assert!(provider.turn_requests().is_empty());
    finish(&job);
    provider.shutdown();
}

#[tokio::test]
async fn activity_down_prefers_authorized_running_shells_and_switches_only_at_the_list() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    entry.append_output(b"inspection only\n");
    key(&mut host, KeyCode::Down).await;
    settle(&mut host).await;
    let inventory = screen(&mut host);
    assert!(
        inventory.contains(entry.id()) && !inventory.contains("inspection only"),
        "{inventory}"
    );
    assert!(inventory.contains("workers"));
    key(&mut host, KeyCode::Right).await;
    let workers = screen(&mut host);
    assert!(workers.contains("No active workers") && workers.contains("jobs"));
    key(&mut host, KeyCode::Left).await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains(entry.id()));
    key(&mut host, KeyCode::Enter).await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains("inspection only"));
    key(&mut host, KeyCode::Right).await;
    assert!(panel(&host).output.is_some());
    key(&mut host, KeyCode::Esc).await;
    screen(&mut host);
    ctrl(&mut host, 'd').await;
    screen(&mut host);
    key(&mut host, KeyCode::Left).await;
    assert!(panel(&host).confirm.is_none());
    ctrl(&mut host, 'y').await;
    assert!(entry.kill_reason().is_none());
    assert!(provider.turn_requests().is_empty());
    finish(&entry);
    provider.shutdown();
}

const ASK: &str = "auto_resume=false\n[permissions]\nshell=\"ask\"\n";

#[tokio::test]
async fn activity_down_discloses_no_unapproved_shell_presence_and_manual_navigation_still_asks() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ASK);
    let mut host = test_host(&fixture).await;
    key(&mut host, KeyCode::Down).await;
    let empty = screen(&mut host);
    key(&mut host, KeyCode::Esc).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    key(&mut host, KeyCode::Down).await;
    assert_eq!(empty, screen(&mut host));
    assert!(matches!(host.state.overlay, Overlay::Workers(_)));
    assert!(host.job_review.is_none() && host.state.pending_permission.is_none());
    key(&mut host, KeyCode::Right).await;
    consent(&mut host, "bash_output list", 'y').await;
    consent(&mut host, &format!("bash_output {}", entry.id()), 'y').await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains(entry.id()));
    key(&mut host, KeyCode::Esc).await;
    key(&mut host, KeyCode::Down).await;
    assert!(matches!(host.state.overlay, Overlay::Workers(_)));
    assert!(host.job_review.is_none());
    assert!(provider.turn_requests().is_empty());
    finish(&entry);
    provider.shutdown();
}

#[derive(Default)]
struct LiveTurn {
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl opencode_core::Provider for LiveTurn {
    fn name(&self) -> &str {
        "anthropic"
    }
    async fn stream(
        &self,
        _: opencode_core::CompletionRequest,
    ) -> Result<opencode_core::ProviderStream, opencode_core::ProviderError> {
        use opencode_core::StreamChunk;
        self.started.notify_one();
        self.release.notified().await;
        Ok(Box::pin(futures::stream::iter([
            Ok(StreamChunk::TextDelta("parent complete".into())),
            Ok(StreamChunk::Done {
                stop_reason: "end_turn".into(),
            }),
        ])))
    }
}

async fn live(host: &mut Host) -> Arc<LiveTurn> {
    let gate = Arc::new(LiveTurn::default());
    // A real live turn must use the provider registered on this route.
    if let Some(name) = &host.active_agent {
        host.runtime
            .custom_agents
            .iter_mut()
            .find(|agent| agent.definition.name == *name)
            .unwrap()
            .provider = gate.clone();
    } else {
        host.runtime.provider = gate.clone();
    }
    let row = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap();
    host.runner = host
        .runtime
        .runner_for_agent(&row, host.active_agent.as_deref());
    host.start_turn("hold this turn".into(), TurnSource::Prompt);
    tokio::time::timeout(Duration::from_secs(5), gate.started.notified())
        .await
        .unwrap();
    host.drain_events();
    assert!(host.state.busy);
    gate
}

#[tokio::test]
async fn activity_live_build_uses_per_shell_consent_without_interrupting_the_parent() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ASK);
    let mut host = test_host(&fixture).await;
    let gate = live(&mut host).await;
    let job = host.active_job;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    entry.append_output(b"just this shell\n");
    submit_draft(&mut host, "/jobs").await;
    let output = format!("bash_output {}", entry.id());
    consent(&mut host, "bash_output list", 'y').await;
    consent(&mut host, &output, 'y').await;
    settle(&mut host).await;
    assert_eq!(panel(&host).turn, job);
    assert!(screen(&mut host).contains(entry.id()));
    key(&mut host, KeyCode::Enter).await;
    consent(&mut host, &output, 'y').await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains("just this shell"));
    ctrl(&mut host, 'd').await;
    screen(&mut host);
    ctrl(&mut host, 'y').await;
    consent(&mut host, &format!("bash_kill {}", entry.id()), 'y').await;
    settle(&mut host).await;
    assert_eq!(entry.kill_reason(), Some(KillReason::Killed));
    assert!(!entry.notice_claimed() && !host.runner.is_cancelled());
    assert_eq!(host.active_job, job);
    gate.release.notify_one();
    assert_eq!(
        next_turn(&mut host).await.final_text.as_deref(),
        Some("parent complete")
    );
    host.sync_jobs();
    assert!(host.state.overlay.is_none() && host.job_review.is_none());
    assert!(provider.turn_requests().is_empty());
    finish(&entry);
    provider.shutdown();
}

#[tokio::test]
async fn activity_delayed_live_stop_cannot_cross_into_the_next_turn_of_the_same_chat() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let gate = live(&mut host).await;
    let original = host.active_job;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    ctrl(&mut host, 'p').await;
    host.handle_terminal_event(Event::Paste("jobs".into()))
        .await;
    key(&mut host, KeyCode::Enter).await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains(entry.id()));
    ctrl(&mut host, 'd').await;
    screen(&mut host);
    ctrl(&mut host, 'y').await;
    let approved = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(approved, Background::Jobs { allowed: true, .. }));
    gate.release.notify_one();
    next_turn(&mut host).await;
    let next = live(&mut host).await;
    assert_ne!(host.active_job, original);
    host.handle_background(approved).await;
    host.sync_jobs();
    assert!(entry.kill_reason().is_none() && !entry.notice_claimed());
    assert!(host.job_review.is_none() && host.state.overlay.is_none());
    next.release.notify_one();
    next_turn(&mut host).await;
    assert!(provider.turn_requests().is_empty());
    finish(&entry);
    provider.shutdown();
}

#[tokio::test]
async fn activity_completed_turn_withdraws_unanswered_shell_access_without_granting_always() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ASK);
    let mut host = test_host(&fixture).await;
    let gate = live(&mut host).await;
    submit_draft(&mut host, "/jobs").await;
    excerpt::approval(&mut host).await;
    assert!(screen(&mut host).contains("bash_output list"));
    gate.release.notify_one();
    next_turn(&mut host).await;
    host.sync_jobs();
    assert!(host.job_review.is_none());
    key(&mut host, KeyCode::Char('a')).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.state.pending_permission.is_some() {
            let event = host.events.recv().await.unwrap();
            host.handle_agent_event(event);
        }
    })
    .await
    .unwrap();
    host.sync_jobs();
    assert!(host.state.overlay.is_none() && host.state.prompt_available());
    assert_eq!(
        host.runtime
            .permission_engine
            .evaluate(opencode_core::PermissionAction::Shell, "bash_output list"),
        opencode_core::PermissionEffect::Ask
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn activity_down_leaves_edits_tool_cards_files_queue_and_custom_commands_alone() {
    use crate::tui::state::ToolCard;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("line 1\nline 2");
    key(&mut host, KeyCode::Down).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "line 1\nline 2");
    host.state.composer.clear();
    host.state
        .transcript
        .push(TranscriptEntry::Tool(Box::new(ToolCard::new(
            "c",
            "read",
            json!({"path":"x"}),
        ))));
    key(&mut host, KeyCode::Down).await;
    assert_eq!(host.state.selected_tool, Some(0));
    assert!(host.state.overlay.is_none());
    let mut host = test_host(&fixture).await;
    fixture.write_workspace_file("doc.pdf", "%PDF-1.7");
    submit_draft(&mut host, "/attach doc.pdf").await;
    key(&mut host, KeyCode::Down).await;
    assert!(host.state.has_files() && host.state.overlay.is_none());
    let mut host = test_host(&fixture).await;
    let gate = live(&mut host).await;
    type_into(&mut host.state, "queued");
    ctrl(&mut host, 'q').await;
    assert!(host.state.queued().is_some());
    key(&mut host, KeyCode::Down).await;
    assert!(host.state.overlay.is_none() && host.state.queued().is_some());
    host.state.followups.pause();
    gate.release.notify_one();
    next_turn(&mut host).await;
    fixture.write_command("jobs", "run my custom jobs");
    let mut host = test_host(&fixture).await;
    key(&mut host, KeyCode::Down).await;
    screen(&mut host);
    assert!(matches!(host.state.overlay, Overlay::Workers(_)));
    key(&mut host, KeyCode::Right).await;
    assert!(matches!(host.state.overlay, Overlay::Workers(_)));
    assert!(host.job_review.is_none());
    fixture.write_command("workers", "run my custom workers");
    let mut host = test_host(&fixture).await;
    key(&mut host, KeyCode::Down).await;
    assert!(host.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn activity_silent_routing_honors_explicit_job_denies_inside_a_generic_list_grant() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let child = register(host.session_id, host.runtime.workspace_root.clone());
    host.runtime
        .permission_engine
        .add_rule(opencode_core::PermissionRule {
            action: opencode_core::PermissionAction::Shell,
            pattern: format!("bash_output {}", child.id()),
            scope: opencode_core::PermissionScope::Project,
            effect: opencode_core::PermissionEffect::Deny,
        })
        .unwrap();
    key(&mut host, KeyCode::Down).await;
    assert!(matches!(host.state.overlay, Overlay::Workers(_)) && host.job_review.is_none());
    assert!(!screen(&mut host).contains(child.id()));
    key(&mut host, KeyCode::Right).await;
    settle(&mut host).await;
    assert!(panel(&host).rows.is_empty());
    let denied = screen(&mut host);
    assert!(denied.contains("Shell access was denied.") && !denied.contains(child.id()));
    assert!(provider.turn_requests().is_empty());
    finish(&child);
    provider.shutdown();
}

#[tokio::test]
async fn activity_custom_primaries_and_replaced_permission_requesters_cannot_inherit_live_jobs() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    fixture.write_project_agent(
        "observer",
        "---\nmode: primary\ntools: glob\n---\nObserve only.",
    );
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/agent observer").await;
    assert_eq!(host.active_agent.as_deref(), Some("observer"));
    let gate = live(&mut host).await;
    assert!(host.state.shell_turn.is_none());
    submit_draft(&mut host, "/jobs").await;
    assert!(host.job_review.is_none() && !matches!(host.state.overlay, Overlay::Jobs(_)));
    gate.release.notify_one();
    next_turn(&mut host).await;
    let mut host = test_host(&fixture).await;
    let gate = live(&mut host).await;
    let original = host.turn_runner.clone().unwrap();
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    submit_draft(&mut host, "/jobs").await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains(entry.id()));
    key(&mut host, KeyCode::Enter).await;
    let approved = host.bg_rx.recv().await.unwrap();
    assert!(matches!(approved, Background::Jobs { allowed: true, .. }));
    let mut other = original.config().clone();
    other.permission_requester = Arc::new(opencode_core::agent::AllowAllPermissionRequester);
    host.turn_runner = Some(AgentRunner::new(other));
    host.handle_background(approved).await;
    assert!(panel(&host).rows.is_empty() && panel(&host).output.is_none());
    host.sync_jobs();
    assert!(host.state.overlay.is_none());
    host.turn_runner = Some(original);
    gate.release.notify_one();
    next_turn(&mut host).await;
    finish(&entry);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn activity_active_or_incomplete_worker_inventory_precedes_approved_shells() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let child = saved_session(&host, "worker", Some(host.session_id));
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    submit_draft(&mut host, "/workers").await;
    assert!(screen(&mut host).contains(&child.id.to_string()));
    assert!(host.prefer_running_shells());
    let Overlay::Workers(menu) = &mut host.state.overlay else {
        panic!("expected workers")
    };
    menu.rows[0].active = true;
    assert!(!host.prefer_running_shells());
    let Overlay::Workers(menu) = &mut host.state.overlay else {
        panic!("expected workers")
    };
    menu.rows[0].active = false;
    menu.truncated = true;
    assert!(!host.prefer_running_shells());
    finish(&entry);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
