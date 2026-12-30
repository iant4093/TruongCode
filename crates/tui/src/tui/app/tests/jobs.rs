use super::*;

mod activity;
mod reports;
mod status;

use crate::tui::state::jobs::Menu;
use opencode_core::background_shells::KillReason;

fn panel(host: &Host) -> &Menu {
    let Overlay::Jobs(menu) = &host.state.overlay else {
        panic!("expected the background jobs panel")
    };
    menu
}

fn screen(host: &mut Host) -> String {
    fork_picker::draw(host, 104, 26)
}

async fn key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

async fn ctrl(host: &mut Host, ch: char) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char(ch),
        KeyModifiers::CONTROL,
    )))
    .await;
}

async fn settle(host: &mut Host) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.job_review.is_some() {
            let message = host.bg_rx.recv().await.unwrap();
            host.handle_background(message).await;
        }
    })
    .await
    .unwrap();
}

fn register(session: Uuid, workspace: PathBuf) -> Arc<ShellEntry> {
    let entry = Arc::new(ShellEntry::new(
        session,
        workspace,
        "demo --argument sensitiveFlag",
        None,
    ));
    BackgroundShells::global()
        .register(Arc::clone(&entry))
        .unwrap();
    entry
}

fn finish(entry: &ShellEntry) {
    entry.finish(ShellCompletion {
        status: ShellStatus::Exited,
        exit_code: Some(0),
        signal: None,
        completed_at: opencode_core::now_millis(),
    });
    BackgroundShells::global().remove_finished(entry.session_id());
}

const ALLOW: &str = "auto_resume = false\n[permissions]\nshell=\"allow\"\n";

#[tokio::test]
async fn jobs_visits_only_this_project_and_chat_and_shows_filtered_output_on_request() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let root = &host.runtime.workspace_root;
    let entry = register(host.session_id, root.clone());
    let other = register(Uuid::new_v4(), root.clone());
    let nested = register(host.session_id, root.join("nested"));
    let claimed = register(host.session_id, root.clone());
    assert!(claimed.claim_notice());
    entry.set_redaction_values(vec!["launch-key".into()]);
    entry.append_output(
        "step 1\n安全\nsensitiveFlag\nlaunch-key\ntui-test-key\n\u{1b}[33mxmark\n\u{202e}bidi\n"
            .as_bytes(),
    );
    submit_draft(&mut host, "/jobs").await;
    settle(&mut host).await;
    let before = screen(&mut host);
    assert!(before.contains(entry.id()), "{before}");
    assert!(!before.contains("step 1"));
    assert_eq!(panel(&host).rows.len(), 1);
    assert!(panel(&host).output.is_none());
    key(&mut host, KeyCode::Enter).await;
    settle(&mut host).await;
    let after = screen(&mut host);
    assert!(
        after.contains("step 1") && after.contains("安 全"),
        "{after}"
    );
    // Wide characters occupy two cells each on the test terminal.
    assert!(panel(&host)
        .output
        .as_ref()
        .unwrap()
        .lines
        .iter()
        .any(|line| line == "安全"));
    assert!(after.contains("[line hidden]"));
    for hidden in [
        other.id(),
        nested.id(),
        claimed.id(),
        "demo",
        "--argument",
        "sensitiveFlag",
        "launch-key",
        "tui-test-key",
        "xmark",
        "bidi",
    ] {
        assert!(
            !before.contains(hidden) && !after.contains(hidden),
            "{hidden}"
        );
    }
    assert!(!format!("{:?}", host.state.overlay).contains("step 1"));
    assert!(!entry.notice_claimed());
    key(&mut host, KeyCode::Esc).await;
    assert!(panel(&host).output.is_none());
    key(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    assert!(!screen(&mut host).contains("step 1"));
    assert!(provider.turn_requests().is_empty());
    for entry in [entry, other, nested, claimed] {
        finish(&entry);
    }
    provider.shutdown();
}

#[tokio::test]
async fn jobs_stop_requires_a_visible_exact_confirmation_and_preserves_model_notice() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let first = register(host.session_id, host.runtime.workspace_root.clone());
    let second = register(host.session_id, host.runtime.workspace_root.clone());
    submit_draft(&mut host, "/jobs").await;
    settle(&mut host).await;
    assert_eq!(panel(&host).rows.len(), 2);
    key(&mut host, KeyCode::Down).await;
    let (selected, untouched) = if panel(&host).row().unwrap().key.id == first.id() {
        (&first, &second)
    } else {
        (&second, &first)
    };
    for mode in 0..4 {
        screen(&mut host);
        ctrl(&mut host, 'd').await;
        match mode {
            0 => {}
            1 => {
                fork_picker::draw(&mut host, 48, 8);
            }
            2 => {
                screen(&mut host);
                host.handle_terminal_event(Event::Paste("y".into())).await;
            }
            _ => {
                screen(&mut host);
                key(&mut host, KeyCode::Esc).await;
            }
        }
        ctrl(&mut host, 'y').await;
        assert!(selected.kill_reason().is_none() && host.job_review.is_none());
    }
    screen(&mut host);
    ctrl(&mut host, 'd').await;
    assert!(screen(&mut host).contains(&format!("Stop {}?", selected.id())));
    ctrl(&mut host, 'y').await;
    settle(&mut host).await;
    assert_eq!(selected.kill_reason(), Some(KillReason::Killed));
    assert!(untouched.kill_reason().is_none());
    assert!(!selected.notice_claimed());
    assert!(screen(&mut host).contains("stopping"));
    ctrl(&mut host, 'd').await;
    assert!(panel(&host).confirm.is_none());
    assert!(provider.turn_requests().is_empty());
    finish(&first);
    finish(&second);
    provider.shutdown();
}

async fn consent(host: &mut Host, target: &str, answer: char) {
    excerpt::approval(host).await;
    let request = &host.state.pending_permission.as_ref().unwrap().request;
    assert_eq!(request.target, target);
    assert_eq!(request.session_id, host.session_id);
    assert!(panel(host).owns(request));
    let narrow = fork_picker::draw(host, 21, 6);
    assert!(narrow.contains("Enlarge") && !narrow.contains("allow once"));
    key(host, KeyCode::Char('y')).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    let review = screen(host);
    assert!(
        review.contains(target)
            && review.contains("permission required")
            && review.contains("allow once")
            && !review.contains("allow always")
            && !review.contains("enlarge to review"),
        "{review}"
    );
    key(host, KeyCode::Char('a')).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    // Production drains the bus between frames. The prior answered modal
    // may still be visible until the engine finishes its request.
    let id = host.state.pending_permission.as_ref().unwrap().request.id;
    key(host, KeyCode::Char(answer)).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while host
            .state
            .pending_permission
            .as_ref()
            .is_some_and(|modal| modal.request.id == id)
        {
            let event = host.events.recv().await.unwrap();
            host.handle_agent_event(event);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn jobs_separate_list_output_and_stop_permissions_are_once_only_and_fail_closed() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("auto_resume = false\n[permissions]\nshell=\"ask\"\n");
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    let read = format!("bash_output {}", entry.id());
    let stop = format!("bash_kill {}", entry.id());
    entry.append_output(b"ONLY_ON_REQUEST\n");
    submit_draft(&mut host, "/jobs").await;
    consent(&mut host, "bash_output list", 'y').await;
    consent(&mut host, &read, 'y').await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains(entry.id()));
    key(&mut host, KeyCode::Enter).await;
    consent(&mut host, &read, 'y').await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains("ONLY_ON_REQUEST"));
    ctrl(&mut host, 'd').await;
    assert!(screen(&mut host).contains(&format!("Stop {}?", entry.id())));
    ctrl(&mut host, 'y').await;
    consent(&mut host, &stop, 'n').await;
    settle(&mut host).await;
    let after = screen(&mut host);
    assert!(after.contains("Shell access was denied.") && !after.contains("ONLY_ON_REQUEST"));
    assert!(entry.kill_reason().is_none() && !entry.notice_claimed());
    key(&mut host, KeyCode::F(5)).await;
    consent(&mut host, "bash_output list", 'y').await;
    consent(&mut host, &read, 'n').await;
    settle(&mut host).await;
    assert!(panel(&host).rows.is_empty());
    assert!(!screen(&mut host).contains(entry.id()));
    assert!(provider.turn_requests().is_empty());
    finish(&entry);
    provider.shutdown();
}

#[tokio::test]
async fn jobs_rechecks_chat_workspace_mode_selected_identity_and_claim_after_authorization() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    for stale in 0..6 {
        let mut host = test_host(&fixture).await;
        let entry = register(host.session_id, host.runtime.workspace_root.clone());
        submit_draft(&mut host, "/jobs").await;
        settle(&mut host).await;
        assert!(screen(&mut host).contains(entry.id()));
        ctrl(&mut host, 'd').await;
        assert!(screen(&mut host).contains(&format!("Stop {}?", entry.id())));
        ctrl(&mut host, 'y').await;
        assert!(host.job_review.is_some());
        let response = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(response, Background::Jobs { allowed: true, .. }));
        match stale {
            0 => host.state.session_id = Some(Uuid::new_v4()),
            1 => host.state.workspace_root.push("another"),
            2 => host.state.mode = AgentMode::Plan,
            3 => {
                let Overlay::Jobs(menu) = &mut host.state.overlay else {
                    panic!()
                };
                menu.rows[0].key.notification = Uuid::new_v4();
            }
            4 => {
                assert!(entry.claim_notice());
            }
            _ => {
                key(&mut host, KeyCode::Esc).await;
                assert!(host.job_review.is_none());
            }
        }
        host.handle_background(response).await;
        assert!(entry.kill_reason().is_none());
        assert!(host.job_review.is_none());
        if stale != 5 {
            assert!(screen(&mut host).contains("Job changed."));
        }
        finish(&entry);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn jobs_palette_keeps_drafts_and_permission_or_secret_interrupts_review() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    let entry = register(session_id, host.runtime.workspace_root.clone());
    type_into(&mut host.state, "original draft");
    key(&mut host, KeyCode::Left).await;
    let caret = host.state.composer.cursor();
    for secret in [false, true] {
        ctrl(&mut host, 'p').await;
        host.handle_terminal_event(Event::Paste("jobs".into()))
            .await;
        key(&mut host, KeyCode::Enter).await;
        settle(&mut host).await;
        assert!(screen(&mut host).contains(entry.id()));
        ctrl(&mut host, 'd').await;
        assert!(screen(&mut host).contains("Ctrl+Y"));
        if secret {
            host.state.present_secret_request(PendingSecretRequest {
                id: Uuid::new_v4(),
                session_id,
                call_id: "env".into(),
                created_at: 1,
                name: "TEST_KEY".into(),
                reason: None,
                scope: EnvSecretScope::Project,
            });
        } else {
            host.state
                .present_permission(opencode_core::PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id,
                    action: opencode_core::PermissionAction::Shell,
                    target: format!("bash_kill {}", entry.id()),
                    description: None,
                });
        }
        assert!(host.state.overlay.is_none());
        ctrl(&mut host, 'y').await;
        assert!(host.job_review.is_none() && entry.kill_reason().is_none());
        host.state.clear_secret_requests();
        host.state.pending_permission = None;
        assert_eq!(host.state.composer.text(), "original draft");
        assert_eq!(host.state.composer.cursor(), caret);
    }
    finish(&entry);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn jobs_project_deny_cannot_be_bypassed_by_a_list_grant_or_stale_stop() {
    use opencode_core::{PermissionAction, PermissionEffect, PermissionRule, PermissionScope};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    submit_draft(&mut host, "/jobs").await;
    settle(&mut host).await;
    screen(&mut host);
    ctrl(&mut host, 'd').await;
    screen(&mut host);
    ctrl(&mut host, 'y').await;
    let response = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(response, Background::Jobs { allowed: true, .. }));
    for tool in ["bash_kill", "bash_output"] {
        host.runtime
            .permission_engine
            .add_rule(PermissionRule {
                action: PermissionAction::Shell,
                pattern: format!("{tool} {}", entry.id()),
                effect: PermissionEffect::Deny,
                scope: PermissionScope::Project,
            })
            .unwrap();
    }
    host.handle_background(response).await;
    assert!(entry.kill_reason().is_none());
    assert!(screen(&mut host).contains("Job changed."));
    key(&mut host, KeyCode::F(5)).await;
    settle(&mut host).await;
    assert!(panel(&host).rows.is_empty());
    assert!(screen(&mut host).contains("Shell access was denied."));
    assert!(provider.turn_requests().is_empty());
    finish(&entry);
    provider.shutdown();
}

#[tokio::test]
async fn jobs_rejects_arguments_and_read_only_or_busy_reviews_without_sending() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for mode in [AgentMode::Build, AgentMode::Plan, AgentMode::Explore] {
        host.state.mode = mode;
        host.state.busy = mode == AgentMode::Build;
        host.state.composer.clear();
        submit_draft(&mut host, "/jobs").await;
        assert!(!matches!(host.state.overlay, Overlay::Jobs(_)));
        assert!(host.job_review.is_none());
        assert_eq!(host.state.composer.text(), "/jobs");
    }
    host.state.mode = AgentMode::Build;
    host.state.busy = false;
    host.state.composer.clear();
    host.handle_terminal_event(Event::Paste("/jobs stop all".into()))
        .await;
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/jobs stop all");
    assert!(host.active_job.is_none() && host.job_review.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn jobs_defers_completions_until_close_and_honors_an_inline_claim() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("auto_resume=true\n[permissions]\nshell=\"allow\"\n");
    for claimed in [true, false] {
        let mut host = test_host(&fixture).await;
        submit_draft(&mut host, "/jobs").await;
        settle(&mut host).await;
        assert!(screen(&mut host).contains("No active or unreported background shells."));
        let entry = finish_shell(&host, "NORMAL_COMPLETION\n", false);
        let wake = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(wake,Background::ShellCompleted{session_id} if session_id==host.session_id)
        );
        host.handle_background(wake).await;
        assert_eq!(host.deferred_shell, Some(host.session_id));
        assert!(host.active_job.is_none() && !host.state.busy);
        key(&mut host, KeyCode::F(5)).await;
        settle(&mut host).await;
        assert_eq!(panel(&host).row().unwrap().status, ShellStatus::Exited);
        assert!(!entry.notice_claimed());
        assert!(screen(&mut host).contains(entry.id()));
        key(&mut host, KeyCode::Enter).await;
        settle(&mut host).await;
        assert!(screen(&mut host).contains("NORMAL_COMPLETION"));
        key(&mut host, KeyCode::Esc).await;
        assert!(host.active_job.is_none() && !entry.notice_claimed());
        if claimed {
            assert!(entry.claim_notice());
        } else {
            // Closing a palette review restores any existing slash or file
            // popup. Ordinary suggestions must not indefinitely block delivery.
            host.state.composer.set_text("/he");
        }
        key(&mut host, KeyCode::Esc).await;
        if !claimed {
            assert!(matches!(host.state.overlay, Overlay::Slash { .. }));
            assert_eq!(host.state.composer.text(), "/he");
        }
        assert!(host.deferred_shell.is_none());
        assert_eq!(host.state.busy, !claimed);
        if !claimed {
            let result = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(result, Background::Turn { result: Ok(_), .. }));
            host.handle_background(result).await;
            assert!(entry.notice_claimed());
        }
        assert!(host.active_job.is_none() && !host.state.busy);
        BackgroundShells::global().remove_finished(host.session_id);
    }
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

// Intercept the exact dispatch that would otherwise go to the OS clipboard.
async fn copy_decision(host: &mut Host) -> (Uuid, bool) {
    let event = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    let Background::Jobs { id, allowed } = event else {
        panic!("unexpected background event")
    };
    (id, allowed)
}

async fn capture_copy(host: &mut Host, decision: (Uuid, bool)) -> Option<String> {
    let mut captured = None;
    host.jobs_update(decision.0, decision.1, async |text: &str| {
        assert!(captured.is_none());
        captured = Some(text.to_owned());
        Ok("Copied to test clipboard.")
    })
    .await;
    captured
}

async fn preview_output(host: &mut Host) {
    submit_draft(host, "/jobs").await;
    settle(host).await;
    screen(host);
    key(host, KeyCode::Enter).await;
    settle(host).await;
    assert!(panel(host).output.is_some());
}

#[tokio::test]
async fn jobs_home_and_end_navigate_the_checked_tail_and_follow_needs_a_fresh_press() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    for index in 0..60 {
        entry.append_output(format!("VISIBLE_ROW_{index:02}\n").as_bytes());
    }
    preview_output(&mut host).await;
    let tail = screen(&mut host);
    assert!(tail.contains("VISIBLE_ROW_59") && !tail.contains("VISIBLE_ROW_00"));
    key(&mut host, KeyCode::Home).await;
    key(&mut host, KeyCode::End).await; // queued before Home was painted
    let top = screen(&mut host);
    assert!(
        top.contains("VISIBLE_ROW_00") && !top.contains("VISIBLE_ROW_59"),
        "{top}"
    );
    assert!(top.contains("End follow") && !top.contains("Following output"));
    key(&mut host, KeyCode::End).await;
    let following = screen(&mut host);
    assert!(following.contains("VISIBLE_ROW_59") && !following.contains("VISIBLE_ROW_00"));
    assert!(following.contains("Following output") && !following.contains("o Copy page"));
    key(&mut host, KeyCode::Up).await;
    let paused = screen(&mut host);
    assert!(!paused.contains("Following output") && paused.contains("o Copy page"));
    assert!(host.job_review.is_none() && !entry.notice_claimed());
    assert!(provider.turn_requests().is_empty());
    finish(&entry);
    provider.shutdown();
}

#[tokio::test]
async fn jobs_follow_reads_one_filtered_snapshot_per_second_and_pauses_before_copy() {
    use crossterm::event::KeyEventKind;
    use opencode_integrations::env_secrets::EnvSecretScope;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    preview_output(&mut host).await;
    key(&mut host, KeyCode::End).await;
    assert!(host.job_follow_deadline().is_none());
    assert!(screen(&mut host).contains("No output captured yet."));
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
            KeyCode::End,
            KeyModifiers::NONE,
            kind,
        )))
        .await;
        assert!(host.job_follow_deadline().is_none());
    }
    let start = Instant::now();
    key(&mut host, KeyCode::End).await;
    let due = host.job_follow_deadline().unwrap();
    assert!(due >= start + Duration::from_secs(1));
    let size = ratatui::layout::Size::new(104, 26);
    assert!(screen(&mut host).contains("Following output"));
    key(&mut host, KeyCode::End).await;
    assert_eq!(host.job_follow_deadline(), Some(due));
    host.secret_store
        .set(
            &host.runtime.workspace_root,
            "ROTATED_KEY",
            "fresh-value",
            EnvSecretScope::Project,
        )
        .unwrap();
    entry
        .append_output(b"VISIBLE_LATE_LINE\nsensitiveFlag\nfresh-value\n\x1b[31mCOLOR\nINCOMPLETE");
    assert!(!host.poll_job_follow(due - Duration::from_millis(1), size));
    assert!(!screen(&mut host).contains("VISIBLE_LATE_LINE"));
    assert!(host.poll_job_follow(due, size));
    let shown = screen(&mut host);
    assert!(
        shown.contains("VISIBLE_LATE_LINE") && shown.contains("[line hidden]"),
        "{shown}"
    );
    for hidden in [
        "fresh-value",
        "sensitiveFlag",
        "INCOMPLETE",
        "COLOR",
        "o Copy page",
    ] {
        assert!(!shown.contains(hidden), "{hidden}");
    }
    assert!(host.job_follow_deadline().unwrap() >= due + Duration::from_secs(1));
    assert!(!host.poll_job_follow(due, size));
    key(&mut host, KeyCode::Char('o')).await;
    key(&mut host, KeyCode::Char('o')).await;
    assert!(host.job_review.is_none() && host.job_follow_deadline().is_none());
    assert!(screen(&mut host).contains("Paused. Review"));
    key(&mut host, KeyCode::Char('o')).await;
    let decision = copy_decision(&mut host).await;
    let copied = capture_copy(&mut host, decision).await.unwrap();
    assert!(copied.contains("VISIBLE_LATE_LINE"));
    assert!(!copied.contains("fresh-value") && !copied.contains("INCOMPLETE"));
    assert!(provider.turn_requests().is_empty() && !entry.notice_claimed());
    finish(&entry);
    provider.shutdown();
}

#[tokio::test]
async fn jobs_follow_never_inherits_one_shot_consent_or_requests_it_again() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("auto_resume=false\n[permissions]\nshell=\"ask\"\n");
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    entry.append_output(b"original snapshot\n");
    let target = format!("bash_output {}", entry.id());
    submit_draft(&mut host, "/jobs").await;
    consent(&mut host, "bash_output list", 'y').await;
    consent(&mut host, &target, 'y').await;
    settle(&mut host).await;
    screen(&mut host);
    key(&mut host, KeyCode::Enter).await;
    consent(&mut host, &target, 'y').await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains("original snapshot"));
    entry.append_output(b"requires approval\n");
    key(&mut host, KeyCode::End).await;
    let manual = screen(&mut host);
    assert!(
        manual.contains("Manual refresh only") && !manual.contains("requires approval"),
        "{manual}"
    );
    assert!(
        host.job_follow_deadline().is_none()
            && host.job_review.is_none()
            && host.state.pending_permission.is_none()
    );
    key(&mut host, KeyCode::F(5)).await;
    consent(&mut host, &target, 'y').await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains("requires approval"));
    assert!(provider.turn_requests().is_empty() && !entry.notice_claimed());
    finish(&entry);
    provider.shutdown();
}

#[tokio::test]
async fn jobs_follow_rejects_late_output_after_owner_policy_focus_and_layout_changes() {
    use opencode_core::{PermissionAction, PermissionEffect, PermissionRule, PermissionScope};
    let provider = MockAnthropic::start().await;
    for case in [
        "session",
        "workspace",
        "archive",
        "model",
        "agent",
        "turn",
        "requester",
        "identity",
        "claimed",
        "project",
        "list",
        "saved-id",
        "secret",
        "stop",
        "done",
        "paste",
        "focus",
        "resize",
        "missed-resize",
        "hidden",
        "permission",
        "close",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config(ALLOW);
        let mut host = test_host(&fixture).await;
        let entry = register(host.session_id, host.runtime.workspace_root.clone());
        entry.append_output(b"FIRST_OUTPUT\n");
        preview_output(&mut host).await;
        screen(&mut host);
        key(&mut host, KeyCode::End).await;
        let due = host.job_follow_deadline().unwrap();
        assert!(screen(&mut host).contains("Following output"));
        let mut size = ratatui::layout::Size::new(104, 26);
        match case {
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "workspace" => host.state.workspace_root.push("moved"),
            "archive" => host
                .runtime
                .repository
                .set_session_archived(host.session_id, true)
                .unwrap(),
            "model" => host.state.model_id = "other".into(),
            "agent" => host.state.active_agent = Some("other".into()),
            "turn" => host.active_job = Some(123),
            "requester" => {
                let mut cfg = host.runner.config().clone();
                host.runtime.permission_requester =
                    Arc::new(opencode_core::agent::AllowAllPermissionRequester);
                cfg.permission_requester = host.runtime.permission_requester.clone();
                host.runner = AgentRunner::new(cfg);
            }
            "identity" => {
                let Overlay::Jobs(menu) = &mut host.state.overlay else {
                    unreachable!()
                };
                menu.rows[0].key.notification = Uuid::new_v4();
            }
            "claimed" => assert!(entry.claim_notice()),
            "project" => std::fs::write(
                &fixture.paths.project_config,
                "[permissions]\nshell=\"deny\"\n",
            )
            .unwrap(),
            "list" => host
                .runtime
                .permission_engine
                .add_rule(PermissionRule {
                    action: PermissionAction::Shell,
                    pattern: "bash_output list".into(),
                    effect: PermissionEffect::Deny,
                    scope: PermissionScope::Project,
                })
                .unwrap(),
            "saved-id" => {
                host.runtime
                    .repository
                    .upsert_approval(
                        &host.runtime.workspace_key,
                        PermissionAction::Shell,
                        &format!("bash_output {}", entry.id()),
                        PermissionEffect::Deny,
                    )
                    .unwrap();
            }
            "secret" => std::fs::write(&fixture.paths.auth_file, "invalid toml").unwrap(),
            "stop" => assert!(entry.request_kill(KillReason::Killed)),
            "done" => {
                entry.finish(ShellCompletion {
                    status: ShellStatus::Exited,
                    exit_code: Some(0),
                    signal: None,
                    completed_at: opencode_core::now_millis(),
                });
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("End".into())).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
                screen(&mut host);
                key(&mut host, KeyCode::End).await;
                assert!(host.job_follow_deadline().is_none());
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(101, 23)).await;
            }
            "missed-resize" => size.width += 1,
            "hidden" => {
                assert!(fork_picker::draw(&mut host, 36, 7).contains("Enlarge"));
            }
            "permission" => host
                .state
                .present_permission(opencode_core::PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: host.session_id,
                    action: PermissionAction::Read,
                    target: "pending".into(),
                    description: None,
                }),
            "close" => key(&mut host, KeyCode::Esc).await,
            _ => unreachable!(),
        }
        entry.append_output(b"UNREVIEWED_LATE_LINE\n");
        host.poll_job_follow(due, size);
        assert!(host.job_follow_deadline().is_none(), "{case}");
        assert!(host.job_review.is_none(), "{case}");
        let frame = screen(&mut host);
        assert!(
            !frame.contains("UNREVIEWED_LATE_LINE") && !frame.contains("Following output"),
            "{case}: {frame}"
        );
        if matches!(case, "stop" | "done") {
            assert!(
                frame.contains("Follow stopped.") && !entry.notice_claimed(),
                "{case}"
            );
        }
        finish(&entry);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn jobs_copy_only_the_visible_filtered_page_once_after_rendering() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    entry.append_output("unseen\nsensitiveFlag\nmiddle\n安全\nlast\n".as_bytes());
    preview_output(&mut host).await;
    key(&mut host, KeyCode::Char('o')).await;
    assert!(host.job_review.is_none());
    let screen = fork_picker::draw(&mut host, 54, 11);
    assert!(
        screen.contains("o Copy page") && screen.contains("middle") && !screen.contains("unseen"),
        "{screen}"
    );
    key(&mut host, KeyCode::Up).await;
    key(&mut host, KeyCode::Char('o')).await;
    assert!(host.job_review.is_none());
    let screen = fork_picker::draw(&mut host, 54, 11);
    assert!(
        screen.contains("[line hidden]") && !screen.contains("last"),
        "{screen}"
    );
    key(&mut host, KeyCode::Char('o')).await;
    assert!(host.job_review.is_some());
    let pending = format!("{:?}", panel(&host).pending.as_ref().unwrap().action);
    assert!(!pending.contains("middle") && !pending.contains("sensitiveFlag"));
    let decision = copy_decision(&mut host).await;
    let copied = capture_copy(&mut host, decision).await;
    assert_eq!(copied.as_deref(), Some("[line hidden]\nmiddle\n安全"));
    assert!(capture_copy(&mut host, decision).await.is_none());
    let shown = fork_picker::draw(&mut host, 54, 11);
    assert!(
        shown.contains("Copied to test clipboard.") && !shown.contains("unseen"),
        "{shown}"
    );
    assert!(!entry.notice_claimed() && entry.kill_reason().is_none());
    key(&mut host, KeyCode::Esc).await;
    key(&mut host, KeyCode::Esc).await;
    assert!(!rendered_screen(&host.state).contains("middle"));
    assert!(provider.turn_requests().is_empty());
    finish(&entry);
    provider.shutdown();
}

#[tokio::test]
async fn jobs_copy_requires_a_new_exact_permission_and_f5_keeps_the_job() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("auto_resume = false\n[permissions]\nshell=\"ask\"\n");
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    entry.append_output(b"reviewed\n");
    let target = format!("bash_output {}", entry.id());
    submit_draft(&mut host, "/jobs").await;
    consent(&mut host, "bash_output list", 'y').await;
    consent(&mut host, &target, 'y').await;
    settle(&mut host).await;
    screen(&mut host);
    key(&mut host, KeyCode::Enter).await;
    consent(&mut host, &target, 'y').await;
    settle(&mut host).await;
    screen(&mut host);
    key(&mut host, KeyCode::Char('o')).await;
    consent(&mut host, &target, 'y').await;
    let decision = copy_decision(&mut host).await;
    assert_eq!(
        capture_copy(&mut host, decision).await.as_deref(),
        Some("reviewed")
    );
    entry.append_output(b"next line\n");
    screen(&mut host);
    key(&mut host, KeyCode::F(5)).await;
    consent(&mut host, &target, 'y').await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains("next line"));
    key(&mut host, KeyCode::Char('o')).await;
    consent(&mut host, &target, 'n').await;
    let decision = copy_decision(&mut host).await;
    assert!(!decision.1);
    assert!(capture_copy(&mut host, decision).await.is_none());
    assert!(screen(&mut host).contains("Shell access was denied"));
    assert!(panel(&host).output.is_none() && !entry.notice_claimed());
    assert!(provider.turn_requests().is_empty());
    finish(&entry);
    provider.shutdown();
}

#[tokio::test]
async fn jobs_copy_rejects_changed_output_credentials_owners_and_cancelled_authorizations() {
    use opencode_integrations::env_secrets::EnvSecretScope;
    let provider = MockAnthropic::start().await;
    for stale in 0..12 {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config(ALLOW);
        let mut host = test_host(&fixture).await;
        let entry = register(host.session_id, host.runtime.workspace_root.clone());
        entry.append_output(b"reviewed-value\n");
        preview_output(&mut host).await;
        assert!(screen(&mut host).contains("reviewed-value"));
        key(&mut host, KeyCode::Char('o')).await;
        let decision = copy_decision(&mut host).await;
        assert!(decision.1);
        match stale {
            0 => entry.append_output(b"newly arrived\n"),
            1 => {
                host.secret_store
                    .set(
                        &host.runtime.workspace_root,
                        "ROTATED_KEY",
                        "reviewed-value",
                        EnvSecretScope::Project,
                    )
                    .unwrap();
            }
            2 => std::fs::write(&fixture.paths.auth_file, "invalid toml").unwrap(),
            3 => host.state.session_id = Some(Uuid::new_v4()),
            4 => host.state.workspace_root.push("other"),
            5 => host.state.mode = AgentMode::Plan,
            6 => {
                let Overlay::Jobs(menu) = &mut host.state.overlay else {
                    panic!()
                };
                menu.rows[0].key.notification = Uuid::new_v4();
            }
            7 => assert!(entry.claim_notice()),
            8 => host
                .runtime
                .permission_engine
                .add_rule(opencode_core::PermissionRule {
                    action: opencode_core::PermissionAction::Shell,
                    pattern: format!("bash_output {}", entry.id()),
                    effect: opencode_core::PermissionEffect::Deny,
                    scope: opencode_core::PermissionScope::Project,
                })
                .unwrap(),
            9 => {
                host.handle_terminal_event(Event::Resize(76, 20)).await;
            }
            10 => {
                host.handle_terminal_event(Event::Paste("different view".into()))
                    .await;
            }
            _ => key(&mut host, KeyCode::Esc).await,
        }
        assert!(
            capture_copy(&mut host, decision).await.is_none(),
            "case {stale}"
        );
        assert!(host.job_review.is_none());
        let view = screen(&mut host);
        assert!(
            !view.contains("reviewed-value") && !view.contains("newly arrived"),
            "{view}"
        );
        assert!(entry.kill_reason().is_none());
        finish(&entry);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn jobs_copy_excludes_placeholders_partial_output_and_transport_errors() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    entry.append_output(b"pending");
    preview_output(&mut host).await;
    assert!(!screen(&mut host).contains("Copy page"));
    key(&mut host, KeyCode::Char('o')).await;
    assert!(host.job_review.is_none());
    entry.append_output(b" complete\n");
    key(&mut host, KeyCode::F(5)).await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains("pending complete"));
    key(&mut host, KeyCode::Char('o')).await;
    let (id, allowed) = copy_decision(&mut host).await;
    host.jobs_update(id, allowed, async |text: &str| {
        assert_eq!(text, "pending complete");
        Err(std::io::Error::other("unsafe transport details"))
    })
    .await;
    let screen = screen(&mut host);
    assert!(
        screen.contains("Clipboard unavailable") && !screen.contains("unsafe transport"),
        "{screen}"
    );
    assert!(!entry.notice_claimed() && provider.turn_requests().is_empty());
    finish(&entry);
    provider.shutdown();
}

#[tokio::test]
async fn docked_chat_copies_only_the_painted_job_page_with_its_original_screen() {
    use crate::tui::terminal_pane::Panel;
    use ratatui::layout::Size;
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    let rows: Vec<_> = ('A'..='N').map(|ch| ch.to_string().repeat(50)).collect();
    entry.append_output(format!("{}\n", rows.concat()).as_bytes());
    preview_output(&mut host).await;
    let (dock, _receiver) = Panel::docked_fixture();
    host.state.terminals = dock;
    let shown = fork_picker::draw(&mut host, 112, 16);
    let page = panel(&host).reviewed.as_ref().unwrap();
    assert_eq!((page.width, page.offset, page.rows), (50, 6, 8));
    assert_eq!(panel(&host).screen, Some(Size::new(112, 16)));
    assert!(!shown.contains(&rows[5]) && rows[6..].iter().all(|row| shown.contains(row)));
    key(&mut host, KeyCode::Char('o')).await;
    assert!(host.job_review.is_some());
    let decision = copy_decision(&mut host).await;
    let text = capture_copy(&mut host, decision).await.unwrap();
    assert_eq!(text, rows[6..].join("\n"));
    assert!(host.state.terminals.shutdown().await);
    let full = fork_picker::draw(&mut host, 112, 16);
    assert!(full.contains(&rows[0]));
    let page = panel(&host).reviewed.as_ref().unwrap();
    assert_eq!((page.width, page.offset, page.rows), (102, 0, 8));
    assert!(!entry.notice_claimed());
    finish(&entry);
}

#[tokio::test]
async fn jobs_copy_respects_soft_wrap_boundaries_and_requires_a_repaint_after_resize() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    let rows = ["A", "B", "C", "D"].map(|letter| letter.repeat(48));
    entry.append_output(format!("{}\n", rows.join("")).as_bytes());
    preview_output(&mut host).await;
    screen(&mut host);
    host.handle_terminal_event(Event::Resize(54, 11)).await;
    key(&mut host, KeyCode::Char('o')).await;
    assert!(host.job_review.is_none());
    let shown = fork_picker::draw(&mut host, 54, 11);
    assert!(
        !shown.contains(&rows[0]) && shown.contains(&rows[1]),
        "{shown}"
    );
    key(&mut host, KeyCode::Char('o')).await;
    let decision = copy_decision(&mut host).await;
    let text = capture_copy(&mut host, decision).await.unwrap();
    assert_eq!(text, rows[1..].join("\n"));
    assert_eq!(panel(&host).offset, 1);
    assert!(!entry.notice_claimed() && provider.turn_requests().is_empty());
    finish(&entry);
    provider.shutdown();
}

#[tokio::test]
async fn jobs_long_output_scroll_reuses_the_same_layout_and_copies_only_checked_rows() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    let middle = "r".repeat(65_500);
    entry.append_output(format!("FIRST {middle}  LAST\n").as_bytes());
    preview_output(&mut host).await;
    let tail = screen(&mut host);
    assert!(tail.contains("LAST") && !tail.contains("FIRST"));
    let initial = panel(&host).layout.clone().unwrap();
    key(&mut host, KeyCode::Home).await;
    let start = screen(&mut host);
    assert!(start.contains("FIRST") && !start.contains("LAST"));
    assert!(Arc::ptr_eq(&initial, panel(&host).layout.as_ref().unwrap()));
    host.handle_terminal_event(Event::Resize(54, 11)).await;
    let resized = fork_picker::draw(&mut host, 54, 11);
    assert!(resized.contains("FIRST") && !resized.contains("LAST"));
    let narrow = panel(&host).layout.clone().unwrap();
    assert!(!Arc::ptr_eq(&initial, &narrow));
    key(&mut host, KeyCode::Char('o')).await;
    let decision = copy_decision(&mut host).await;
    let text = capture_copy(&mut host, decision).await.unwrap();
    assert_eq!(text, format!("FIRST \n{0}\n{0}", "r".repeat(48)));
    entry.append_output(b"REPLACEMENT\n");
    fork_picker::draw(&mut host, 54, 11);
    key(&mut host, KeyCode::F(5)).await;
    settle(&mut host).await;
    let refreshed = fork_picker::draw(&mut host, 54, 11);
    assert!(refreshed.contains("REPLACEMENT"));
    assert!(!Arc::ptr_eq(&narrow, panel(&host).layout.as_ref().unwrap()));
    assert!(initial.source.upgrade().is_none());
    assert!(!entry.notice_claimed() && provider.turn_requests().is_empty());
    finish(&entry);
    provider.shutdown();
}

#[tokio::test]
async fn jobs_shell_pages_hold_split_emoji_and_incomplete_lines_without_advancing_the_clock() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    let first = format!(
        "{}{}\ntail ",
        format!("{}\n", "x".repeat(1023)).repeat(63),
        "x".repeat(1017)
    );
    assert_eq!(first.len(), 65_535);
    entry.append_output(first.as_bytes());
    let emoji = "😀 end".as_bytes();
    let euro = "€".as_bytes();
    entry.append_output(&emoji[..1]);
    preview_output(&mut host).await;
    let initial = screen(&mut host);
    assert!(
        initial.contains("Incomplete line withheld")
            && !initial.contains("tail ")
            && !initial.contains('\u{fffd}'),
        "{initial}"
    );
    key(&mut host, KeyCode::End).await;
    let size = ratatui::layout::Size::new(104, 26);
    assert!(screen(&mut host).contains("Following output"));
    let due = host.job_follow_deadline().unwrap();
    entry.append_output(&emoji[1..]);
    entry.append_output(&euro[..2]);
    assert!(!host.poll_job_follow(due - Duration::from_millis(1), size));
    assert!(host.poll_job_follow(due, size));
    let held = screen(&mut host);
    assert!(
        held.contains("Incomplete line withheld")
            && !held.contains("😀")
            && !held.contains('\u{fffd}'),
        "{held}"
    );
    assert!(!host.poll_job_follow(due, size));
    let next = host.job_follow_deadline().unwrap();
    assert!(next >= due + Duration::from_secs(1));
    entry.append_output(&euro[2..]);
    entry.append_output(b"\n");
    assert!(host.poll_job_follow(next, size));
    let shown = screen(&mut host);
    // draw() concatenates all cells, including the placeholder after 😀.
    assert!(
        shown.contains("tail 😀  end€")
            && shown.contains("Older output omitted")
            && !shown.contains("Incomplete line withheld")
            && !shown.contains("o Copy page")
            && !shown.contains('\u{fffd}'),
        "{shown}"
    );
    let tail = panel(&host).output.as_ref().unwrap();
    assert_eq!(tail.lines.join("\n").encode_utf16().count(), 65_536);
    assert_eq!(tail.lines.last().map(String::as_str), Some("tail 😀 end€"));
    assert!(tail.earlier && tail.clipped && !tail.pending_line);
    assert!(!host.poll_job_follow(next, size));
    entry.append_output(b"Bearer private");
    let deadline = host.job_follow_deadline().unwrap();
    assert!(host.poll_job_follow(deadline, size));
    let blocked = screen(&mut host);
    assert!(
        blocked.contains("Older output omitted")
            && blocked.contains("Incomplete line withheld")
            && !blocked.contains("Bearer")
            && !blocked.contains("private"),
        "{blocked}"
    );
    key(&mut host, KeyCode::Home).await;
    let narrow = fork_picker::draw(&mut host, 52, 22);
    assert!(
        narrow.contains("Truncated · Line pending")
            && narrow.contains("Home · End follow")
            && !narrow.contains("Bearer"),
        "{narrow}"
    );
    assert!(host.job_follow_deadline().is_none());
    assert!(endpoint.turn_requests().is_empty());
    finish(&entry);
    endpoint.shutdown();
}

#[tokio::test]
async fn shell_bindings_preserve_scroll_and_require_a_new_painted_stop_review() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    host.state.keymap = serde_json::from_str(
        r#"{"keybinds":{
        "composer.shell.up":"down","composer.shell.down":"up",
        "composer.shell.select":"f7","composer.shell.kill":"f6"
    }}"#,
    )
    .unwrap();
    let one = register(host.session_id, host.runtime.workspace_root.clone());
    let two = register(host.session_id, host.runtime.workspace_root.clone());
    for entry in [&one, &two] {
        entry.append_output("checked output\n".repeat(70).as_bytes());
    }
    submit_draft(&mut host, "/jobs").await;
    settle(&mut host).await;
    let before = screen(&mut host);
    assert!(
        before.contains("F7  Output") && before.contains("F6  Review stop"),
        "{before}"
    );
    assert!(!before.contains("Ctrl+D") && !before.contains("checked output"));
    assert_eq!(panel(&host).selected, 0);
    key(&mut host, KeyCode::Up).await;
    assert_eq!(panel(&host).selected, 1);
    let (target, other) = if panel(&host).row().unwrap().key.id == one.id() {
        (&one, &two)
    } else {
        (&two, &one)
    };
    screen(&mut host);
    key(&mut host, KeyCode::Enter).await;
    ctrl(&mut host, 'd').await;
    assert!(
        host.job_review.is_none()
            && panel(&host).output.is_none()
            && panel(&host).confirm.is_none()
    );
    screen(&mut host);
    key(&mut host, KeyCode::F(7)).await;
    settle(&mut host).await;
    assert!(screen(&mut host).contains("checked output"));
    key(&mut host, KeyCode::Home).await;
    screen(&mut host);
    assert_eq!(panel(&host).offset, 0);
    key(&mut host, KeyCode::Down).await;
    assert_eq!(panel(&host).offset, 1);
    assert_eq!(panel(&host).selected, 1);
    screen(&mut host);
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::F(6),
        KeyModifiers::NONE,
        crossterm::event::KeyEventKind::Repeat,
    )))
    .await;
    assert!(panel(&host).confirm.is_none());
    for painted in [false, true] {
        screen(&mut host);
        key(&mut host, KeyCode::F(6)).await;
        assert_eq!(panel(&host).confirm.as_ref().unwrap().id, target.id());
        if painted {
            assert!(screen(&mut host).contains("Ctrl+Y"));
            key(&mut host, KeyCode::F(6)).await;
        }
        ctrl(&mut host, 'y').await;
        assert!(
            host.job_review.is_none()
                && target.kill_reason().is_none()
                && other.kill_reason().is_none()
        );
    }
    screen(&mut host);
    key(&mut host, KeyCode::F(6)).await;
    assert!(screen(&mut host).contains(&format!("Stop {}?", target.id())));
    ctrl(&mut host, 'y').await;
    settle(&mut host).await;
    assert_eq!(target.kill_reason(), Some(KillReason::Killed));
    assert!(other.kill_reason().is_none());
    assert!(provider.turn_requests().is_empty());
    finish(&one);
    finish(&two);
    provider.shutdown();
}

#[tokio::test]
async fn jobs_only_show_a_complete_os_result_on_its_authorized_terminal_row() {
    let provider = MockAnthropic::start().await;
    for (status, code, signal, label) in [
        (ShellStatus::Exited, Some(0), None, Some("exit 0")),
        (ShellStatus::Exited, Some(37), None, Some("exit 37")),
        (ShellStatus::Exited, Some(-1), None, Some("exit 4294967295")),
        (ShellStatus::Exited, None, Some(15), Some("signal 15")),
        (ShellStatus::Killed, None, Some(9), Some("signal 9")),
        (
            ShellStatus::TimedOut,
            None,
            Some(i32::MAX),
            Some("signal 2147483647"),
        ),
        (ShellStatus::TimedOut, None, None, None),
        (ShellStatus::Exited, None, Some(0), None),
        (ShellStatus::Killed, None, Some(-2), None),
        (ShellStatus::Exited, Some(0), Some(9), None),
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config(ALLOW);
        let mut host = test_host(&fixture).await;
        let entry = register(host.session_id, host.runtime.workspace_root.clone());
        let unrelated = register(Uuid::new_v4(), host.runtime.workspace_root.clone());
        let complete = |status, exit_code, signal| ShellCompletion {
            status,
            exit_code,
            signal,
            completed_at: opencode_core::now_millis(),
        };
        unrelated.finish(complete(ShellStatus::Exited, Some(817), None));
        entry.append_output(b"sensitiveFlag exit 818 signal 819\n");
        submit_draft(&mut host, "/jobs").await;
        settle(&mut host).await;
        let pending = screen(&mut host);
        assert!(pending.contains("running") && !pending.contains("exit 817"));
        assert!(panel(&host).row().unwrap().outcome().is_none());
        entry.finish(complete(status, code, signal));
        key(&mut host, KeyCode::F(5)).await;
        settle(&mut host).await;
        for detail in [false, true] {
            if detail {
                key(&mut host, KeyCode::Enter).await;
                settle(&mut host).await;
            }
            assert_eq!(panel(&host).row().unwrap().outcome().as_deref(), label);
            for (width, height) in [(52, 11), (104, 26)] {
                let frame = fork_picker::draw(&mut host, width, height);
                assert!(
                    frame.contains(entry.id()) && frame.contains(status.as_str()),
                    "{frame}"
                );
                if let Some(label) = label {
                    assert!(frame.contains(label), "{frame}");
                }
                assert!(
                    !frame.contains(unrelated.id()) && !frame.contains("exit 817"),
                    "{frame}"
                );
                assert!(
                    !frame.contains("sensitiveFlag")
                        && !frame.contains("exit 818")
                        && !frame.contains("signal 819"),
                    "{frame}"
                );
                assert!(
                    !frame.contains("Review stop") && !frame.contains("End follow"),
                    "{frame}"
                );
            }
        }
        assert!(!entry.notice_claimed() && !unrelated.notice_claimed());
        finish(&entry);
        finish(&unrelated);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn jobs_follow_reports_a_signal_without_disclosing_the_final_output_before_f5() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    entry.append_output(b"FIRST_VISIBLE\n");
    preview_output(&mut host).await;
    assert!(screen(&mut host).contains("FIRST_VISIBLE"));
    key(&mut host, KeyCode::End).await;
    let due = host.job_follow_deadline().unwrap();
    assert!(screen(&mut host).contains("Following output"));
    entry.append_output(b"LAST_VISIBLE\n");
    entry.finish(ShellCompletion {
        status: ShellStatus::Killed,
        exit_code: None,
        signal: Some(15),
        completed_at: opencode_core::now_millis(),
    });
    assert!(host.poll_job_follow(due, ratatui::layout::Size::new(104, 26)));
    assert!(host.job_follow_deadline().is_none());
    let stopped = screen(&mut host);
    assert!(
        stopped.contains("killed · signal 15")
            && stopped.contains("Follow stopped.")
            && !stopped.contains("LAST_VISIBLE"),
        "{stopped}"
    );
    key(&mut host, KeyCode::F(5)).await;
    settle(&mut host).await;
    let refreshed = screen(&mut host);
    assert!(
        refreshed.contains("killed · signal 15") && refreshed.contains("LAST_VISIBLE"),
        "{refreshed}"
    );
    assert!(!entry.notice_claimed() && provider.turn_requests().is_empty());
    finish(&entry);
    provider.shutdown();
}

#[tokio::test]
async fn auto_resume_does_not_cross_an_unrelated_modal_or_a_replaced_owner() {
    let provider = MockAnthropic::start().await;
    for case in [
        "commands",
        "help",
        "exit after jobs",
        "agent",
        "archive",
        "workspace",
        "mixed roots",
        "foreign running",
        "workers",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("auto_resume=true\n[permissions]\nshell=\"allow\"\n");
        let mut host = test_host(&fixture).await;
        let session_id = host.session_id;
        let deferred = !matches!(case, "commands" | "help");
        if deferred {
            submit_draft(
                &mut host,
                if case == "workers" {
                    "/workers"
                } else {
                    "/jobs"
                },
            )
            .await;
            settle(&mut host).await;
            assert!(matches!(
                host.state.overlay,
                Overlay::Jobs(_) | Overlay::Workers(_)
            ));
        }
        host.state.composer.set_text("UNSENT_LOCAL_WORDS");
        if case == "commands" {
            ctrl(&mut host, 'p').await;
            assert!(matches!(host.state.overlay, Overlay::Palette(_)));
        } else if case == "help" {
            key(&mut host, KeyCode::F(1)).await;
            assert!(matches!(host.state.overlay, Overlay::Help));
        }
        screen(&mut host);
        let entry = finish_shell(&host, "MATCHED_SHELL_NOTICE\n", false);
        let wake = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(wake, Background::ShellCompleted { session_id: id } if id == session_id));
        host.handle_background(wake).await;
        assert_eq!(
            host.deferred_shell,
            deferred.then_some(session_id),
            "{case}"
        );
        assert!(!host.state.busy && host.active_job.is_none());
        let mut foreign = None;
        match case {
            "exit after jobs" => {
                host.state.overlay = Overlay::ConfirmExit;
                host.sync_jobs();
                assert!(host.deferred_shell.is_none());
                host.state.close_overlay();
            }
            "agent" => host.state.active_agent = Some("changed".into()),
            "archive" => host
                .runtime
                .repository
                .set_session_archived(session_id, true)
                .unwrap(),
            "workspace" => host.state.workspace_root.push("moved"),
            "mixed roots" | "foreign running" => {
                let other = register(session_id, host.runtime.workspace_root.join("nested"));
                other.append_output(b"WRONG_WORKSPACE\n");
                if case == "mixed roots" {
                    other.finish(ShellCompletion {
                        status: ShellStatus::Exited,
                        exit_code: Some(0),
                        signal: None,
                        completed_at: opencode_core::now_millis(),
                    });
                }
                foreign = Some(other);
            }
            _ => {}
        }
        if host.state.overlay.is_modal() {
            key(&mut host, KeyCode::Esc).await;
        }
        host.sync_jobs();
        assert!(host.deferred_shell.is_none(), "{case}");
        assert_eq!(host.state.composer.text(), "UNSENT_LOCAL_WORDS", "{case}");
        if case == "workers" {
            assert!(host.state.busy);
            assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
            assert!(entry.notice_claimed());
        } else {
            assert!(
                host.active_job.is_none() && !host.state.busy && !entry.notice_claimed(),
                "{case}"
            );
            if let Some(other) = foreign {
                assert!(!other.notice_claimed());
                finish(&other);
            }
            assert!(provider.turn_requests().is_empty(), "{case}");
        }
        BackgroundShells::global().remove_finished(session_id);
    }
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("MATCHED_SHELL_NOTICE"));
    assert!(
        !requests[0].contains("UNSENT_LOCAL_WORDS") && !requests[0].contains("WRONG_WORKSPACE")
    );
    provider.shutdown();
}

#[tokio::test]
async fn dismissal_holds_completed_notices_across_reopen_but_allows_a_new_completion_or_turn() {
    for case in [
        "reopen",
        "claimed",
        "removed",
        "another completion",
        "explicit turn",
    ] {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config("auto_resume=true\n[permissions]\nshell=\"allow\"\n");
        let mut host = test_host(&fixture).await;
        let session_id = host.session_id;
        host.rename_session(session_id, "notice fixture".into());
        ctrl(&mut host, 'p').await;
        assert!(screen(&mut host).contains("Commands"));
        let entry = finish_shell(&host, "ALREADY_FINISHED\n", false);
        let running = (case == "another completion")
            .then(|| register(session_id, host.runtime.workspace_root.clone()));
        // Deliver Esc before draining the debounced notification, independent
        // of wall-clock timing. No notice is consumed by this transition.
        key(&mut host, KeyCode::Esc).await;
        host.sync_jobs();
        let held = |host: &Host| {
            host.shell_reviews
                .as_ref()
                .unwrap()
                .holds(session_id, entry.notification_id())
        };
        assert!(held(&host) && !entry.notice_claimed(), "{case}");
        match case {
            "reopen" => {
                host.new_session();
                assert_ne!(host.session_id, session_id);
                host.sync_jobs();
                host.load_session(session_id).await;
                assert_eq!(host.session_id, session_id);
                host.sync_jobs();
                assert!(held(&host));
            }
            "claimed" => assert!(entry.claim_notice()),
            "removed" => BackgroundShells::global().remove_finished(session_id),
            _ => {}
        }
        let wake = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(wake, Background::ShellCompleted { session_id: id } if id == session_id));
        host.handle_background(wake).await;
        assert!(
            !host.state.busy && host.active_job.is_none() && host.deferred_shell.is_none(),
            "{case}"
        );
        assert!(provider.turn_requests().is_empty());
        assert_eq!(held(&host), !matches!(case, "claimed" | "removed"));
        if let Some(other) = &running {
            assert!(!host
                .shell_reviews
                .as_ref()
                .unwrap()
                .holds(session_id, other.notification_id()));
            other.append_output(b"JUST_FINISHED\n");
            other.finish(ShellCompletion {
                status: ShellStatus::Exited,
                exit_code: Some(0),
                signal: None,
                completed_at: opencode_core::now_millis(),
            });
            let wake = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(
                matches!(wake, Background::ShellCompleted { session_id: id } if id == session_id)
            );
            host.handle_background(wake).await;
        } else if case == "explicit turn" {
            submit_draft(&mut host, "Continue normally").await;
        }
        if running.is_some() || case == "explicit turn" {
            assert!(host.state.busy);
            assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
            assert!(entry.notice_claimed() && !held(&host));
            let requests = provider.turn_requests();
            assert_eq!(requests.len(), 1);
            assert!(requests[0].contains("ALREADY_FINISHED"));
            if let Some(other) = running {
                assert!(other.notice_claimed() && requests[0].contains("JUST_FINISHED"));
            } else {
                assert!(requests[0].contains("Continue normally"));
            }
        }
        BackgroundShells::global().remove_finished(session_id);
        provider.shutdown();
    }
}

fn narrow_jobs(host: &mut Host, fixture: &TuiFixture, entry: &ShellEntry, change: &str) {
    use opencode_core::{PermissionAction, PermissionEffect};
    match change {
        "list" | "item" | "stop" => {
            let target = match change {
                "list" => "bash_output list".to_string(),
                "stop" => format!("bash_kill {}", entry.id()),
                _ => format!("bash_output {}", entry.id()),
            };
            host.runtime
                .repository
                .upsert_approval(
                    &host.runtime.workspace_key,
                    PermissionAction::Shell,
                    &target,
                    PermissionEffect::Deny,
                )
                .unwrap();
        }
        "project" => std::fs::write(
            &fixture.paths.project_config,
            "[permissions]\nshell=\"deny\"\n",
        )
        .unwrap(),
        "archive" => host
            .runtime
            .repository
            .set_session_archived(host.session_id, true)
            .unwrap(),
        "requester" => {
            host.runtime.permission_requester =
                Arc::new(opencode_core::agent::AllowAllPermissionRequester);
        }
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn jobs_list_and_stop_recheck_live_policy_and_visible_owner_after_approval() {
    let provider = MockAnthropic::start().await;
    for stop in [false, true] {
        for change in ["list", "item", "project", "archive", "requester", "stop"] {
            if !stop && change == "stop" {
                continue;
            }
            let fixture = TuiFixture::new(&provider.base_url);
            fixture.write_global_config(ALLOW);
            let mut host = test_host(&fixture).await;
            let entry = register(host.session_id, host.runtime.workspace_root.clone());
            submit_draft(&mut host, "/jobs").await;
            if stop {
                settle(&mut host).await;
                assert!(screen(&mut host).contains(entry.id()));
                ctrl(&mut host, 'd').await;
                assert!(screen(&mut host).contains(&format!("Stop {}?", entry.id())));
                ctrl(&mut host, 'y').await;
            }
            assert!(host.job_review.is_some());
            let decision = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(decision, Background::Jobs { allowed: true, .. }));
            narrow_jobs(&mut host, &fixture, &entry, change);
            host.handle_background(decision).await;
            assert!(host.job_review.is_none() && host.state.pending_permission.is_none());
            assert!(panel(&host).rows.is_empty() && panel(&host).output.is_none());
            assert!(
                screen(&mut host).contains("Job changed."),
                "{change}, stop {stop}"
            );
            assert!(entry.kill_reason().is_none() && !entry.notice_claimed());
            finish(&entry);
            host.runtime.shutdown().await;
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn jobs_saved_item_denial_preserves_list_consent_without_naming_the_job() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("auto_resume=false\n[permissions]\nshell=\"ask\"\n");
    let mut host = test_host(&fixture).await;
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    narrow_jobs(&mut host, &fixture, &entry, "item");
    submit_draft(&mut host, "/jobs").await;
    consent(&mut host, "bash_output list", 'y').await;
    settle(&mut host).await;
    let denied = screen(&mut host);
    assert!(denied.contains("Shell access was denied.") && !denied.contains(entry.id()));
    assert!(host.state.pending_permission.is_none() && host.job_review.is_none());
    assert!(panel(&host).rows.is_empty() && panel(&host).output.is_none());
    assert!(entry.kill_reason().is_none() && !entry.notice_claimed());
    assert!(provider.turn_requests().is_empty());
    finish(&entry);
    host.runtime.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn jobs_f5_rechecks_a_custom_primary_that_lost_shell_tools() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(ALLOW);
    fixture.write_project_agent("observer", "---\nmode: primary\n---\nObserve.");
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/agent observer").await;
    assert_eq!(host.active_agent.as_deref(), Some("observer"));
    let entry = register(host.session_id, host.runtime.workspace_root.clone());
    assert!(!host.sync_shell_activity());
    submit_draft(&mut host, "/jobs").await;
    settle(&mut host).await;
    let first = screen(&mut host);
    assert!(first.contains(entry.id()), "{first}");
    key(&mut host, KeyCode::F(5)).await;
    let decision = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(decision, Background::Jobs { allowed: true, .. }));
    fixture.write_project_agent("observer", "---\nmode: primary\ntools: glob\n---\nObserve.");
    host.handle_background(decision).await;
    assert!(screen(&mut host).contains("Job changed."));
    assert!(panel(&host).rows.is_empty() && panel(&host).output.is_none());
    key(&mut host, KeyCode::F(5)).await;
    assert!(host.job_review.is_none() && host.state.pending_permission.is_none());
    assert!(!screen(&mut host).contains(entry.id()));
    assert!(entry.kill_reason().is_none() && !entry.notice_claimed());
    assert!(provider.turn_requests().is_empty());
    finish(&entry);
    host.runtime.shutdown().await;
    provider.shutdown();
}
