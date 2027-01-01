use super::*;
use crate::{
    runtime::goal::GoalStatus,
    tui::goal::{Menu, Phase},
};
use crossterm::event::KeyEventKind;

fn draw(host: &mut Host) -> String {
    super::fork_picker::draw(host, 102, 32)
}
fn menu(host: &Host) -> &Menu {
    host.state.displayed_goal().unwrap_or_else(|| {
        panic!(
            "expected goal: {:?} {:?}",
            host.state.overlay,
            host.state.transcript.last()
        )
    })
}
async fn confirm(host: &mut Host) {
    host_key(host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
}
fn status(host: &Host) -> Option<GoalStatus> {
    let owner = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap()
        .unwrap();
    GoalStatus::read(&host.runtime, &host.secret_store, &owner).unwrap()
}
fn committed(host: &Host) -> Vec<Message> {
    host.runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
}
const DONE: &str = r#"{"verdict":"done","reason":"All checks passed."}"#;
const OBJECTIVE: &str = "Verify the build 🧰\nCheck the suite";
async fn type_line(host: &mut Host, text: &str) {
    for ch in text.chars() {
        if ch == '\n' {
            host_key(host, KeyCode::Enter, KeyModifiers::SHIFT).await;
        } else {
            host_key_plain(host, KeyCode::Char(ch)).await;
        }
    }
    host_key_plain(host, KeyCode::Enter).await;
}

#[tokio::test]
async fn paid_goal_review_is_foreground_once_for_build_and_plan() {
    for mode in [AgentMode::Build, AgentMode::Plan] {
        let provider =
            MockAnthropic::start_scripted(vec![text_sse("Verified"), text_sse(DONE)]).await;
        let f = TuiFixture::new(&provider.base_url);
        let options = f.options().with_mode(mode);
        let mut host = Host::new(
            Runtime::build(options.runtime_options()).await.unwrap(),
            options,
        )
        .unwrap();
        assert_eq!(host.state.mode, mode);
        type_line(&mut host, &format!("/goal {OBJECTIVE}")).await;
        assert!(matches!(menu(&host).phase, Phase::Review(_, false)));
        assert!(!format!("{:?}", host.state.overlay).contains("suite"));
        confirm(&mut host).await;
        assert!(status(&host).is_none());
        let screen = draw(&mut host);
        for label in [
            "Start goal",
            "Ctrl+Y",
            "test-model",
            "paid turn",
            "tool-free checks",
            "Verify the build",
            "Check the suite",
        ] {
            assert!(screen.contains(label), "{label}: {screen}");
        }
        let repeat = KeyEvent::new_with_kind(
            KeyCode::Char('y'),
            KeyModifiers::CONTROL,
            KeyEventKind::Repeat,
        );
        host.handle_terminal_event(Event::Key(repeat)).await;
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        host.handle_terminal_event(Event::Paste("\u{19}\n".into()))
            .await;
        confirm(&mut host).await;
        assert!(provider.turn_requests().is_empty());
        assert!(committed(&host).is_empty());
        assert!(draw(&mut host).contains("Ctrl+Y"));
        let ticket = host
            .state
            .handle_key(
                KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
                Instant::now(),
            )
            .pop()
            .unwrap();
        host.execute_effect(ticket.clone()).await;
        host.execute_effect(ticket).await;
        assert!(host.state.goal_active());
        assert_eq!(host.state.live_tab_job, None);
        assert!(draw(&mut host).contains("goal running"));
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        assert!(host.state.composer.is_empty());
        assert!(!host.state.goal_active());
        let goal = status(&host).unwrap();
        assert!(goal.complete, "{} {}", goal.rounds, goal.reason);
        assert_eq!(goal.objective, OBJECTIVE);
        assert_eq!(goal.rounds, 1);
        assert_eq!(
            committed(&host)
                .iter()
                .filter(|m| m.role == Role::User)
                .count(),
            1
        );
        assert_eq!(
            host.state
                .transcript
                .iter()
                .filter(|entry| matches!(entry,TranscriptEntry::User{text} if text==OBJECTIVE))
                .count(),
            1
        );
        let calls = provider.turn_requests();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|call| !call.contains("/goal ")));
        assert!(calls[1].contains("Verified"));
        assert!(request_json(&calls[1])
            .get("tools")
            .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty)));
        let usage = opencode_storage::stats::read_stats(
            &crate::runtime::database_path(&host.runtime.loaded.paths),
            Some(&host.runtime.workspace_key),
            0,
            i64::MAX,
        )
        .unwrap()
        .usage;
        assert_eq!(usage.goal_checks, 1);
        assert_eq!(usage.steps, 1);
        assert_eq!(usage.asides, 0);
        provider.shutdown();
    }
}

#[tokio::test]
async fn goals_verify_custom_primary_model_and_tools_on_review_and_approval() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("Done"), text_sse(DONE)]).await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_project_agent(
        "coach",
        "---\nmode: primary\nmodel: test-cheap\n---\nVerify changes.",
    );
    f.write_project_agent(
        "fallback",
        "---\nmode: primary\nmodel: missing-model\n---\nReview changes.",
    );
    f.write_project_agent(
        "limited",
        "---\nmode: primary\ntools: read\n---\nUse only read.",
    );
    let mut host = test_host(&f).await;
    for name in ["limited", "fallback"] {
        host.switch_agent(Some(name.to_owned()));
        assert_eq!(host.active_agent.as_deref(), Some(name));
        type_line(&mut host, "/goal test this").await;
        assert!(!matches!(host.state.overlay, Overlay::Goal(_)));
        assert_eq!(host.state.composer.text(), "/goal test this");
        host.state.composer.clear();
    }
    host.switch_agent(Some("coach".into()));
    type_line(&mut host, "/goal verify changes").await;
    let screen = draw(&mut host);
    assert!(
        screen.contains("test-cheap") && screen.contains("agent coach"),
        "{screen}"
    );
    confirm(&mut host).await;
    next_turn(&mut host).await;
    let calls = provider.turn_requests();
    assert_eq!(calls.len(), 2);
    for call in &calls {
        assert_eq!(request_json(call)["model"], "test-cheap");
    }
    type_line(&mut host, "/goal check again").await;
    assert!(draw(&mut host).contains("replaces"));
    f.write_project_agent("coach", "---\nmode: primary\ntools: read\n---\nRead only.");
    confirm(&mut host).await;
    assert!(host.active_job.is_none());
    assert_eq!(provider.turn_requests().len(), 2);
    assert_eq!(host.state.composer.text(), "/goal check again");
    assert_eq!(status(&host).unwrap().objective, "verify changes");
    provider.shutdown();
}

fn save_paused(host: &Host, objective: &str) {
    let repo = &host.runtime.repository;
    let owner = repo.get_session(host.session_id).unwrap().unwrap();
    let expected = repo.session_goal(&owner).unwrap().map(|g| g.revision);
    let next = opencode_storage::repository::SessionGoal {
        revision: Uuid::new_v4(),
        objective: objective.into(),
        rounds: 2,
        stalls: 1,
        complete: false,
        reason: "Review stopped.".into(),
    };
    assert!(repo
        .compare_exchange_goal(&owner, expected, Some(&next))
        .unwrap());
}

async fn palette(host: &mut Host) {
    host_key(host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(host, "goal").await;
    host_key_plain(host, KeyCode::Enter).await;
}

#[tokio::test]
async fn paused_goal_requires_fresh_resume_and_clear_approval_without_touching_the_draft() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("Verified"), text_sse(DONE)]).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    save_paused(&host, OBJECTIVE);
    host.state.composer.set_text("unfinished user prompt");
    palette(&mut host).await;
    let screen = draw(&mut host);
    for label in [
        "Goal paused",
        "2 checks",
        "Review stopped",
        "R Resume",
        "C Clear",
    ] {
        assert!(screen.contains(label), "{label}: {screen}");
    }
    host_key_plain(&mut host, KeyCode::Char('r')).await;
    confirm(&mut host).await; // unpainted
    assert!(host.active_job.is_none());
    assert!(draw(&mut host).contains("Resume once"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "unfinished user prompt");
    assert_eq!(status(&host).unwrap().rounds, 2);
    assert!(provider.turn_requests().is_empty());

    palette(&mut host).await;
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Char('r')).await;
    assert!(draw(&mut host).contains("fresh budget"));
    confirm(&mut host).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert_eq!(host.state.composer.text(), "unfinished user prompt");
    let done = status(&host).unwrap();
    assert!(done.complete);
    assert_eq!(done.rounds, 1);
    assert_eq!(done.objective, OBJECTIVE);
    assert!(draw(&mut host).contains("◎ goal complete"));
    let history = committed(&host);

    palette(&mut host).await;
    let screen = draw(&mut host);
    assert!(screen.contains("Goal complete") && !screen.contains("R Resume"));
    host_key_plain(&mut host, KeyCode::Char('c')).await;
    assert!(draw(&mut host).contains("Ctrl+Y Clear"));
    save_paused(&host, "Replacement");
    confirm(&mut host).await;
    assert_eq!(status(&host).unwrap().objective, "Replacement");
    assert_eq!(host.state.composer.text(), "unfinished user prompt");
    host.state.composer.clear();
    type_line(&mut host, "/goal clear").await;
    confirm(&mut host).await;
    assert!(status(&host).is_some());
    assert!(draw(&mut host).contains("Replacement"));
    confirm(&mut host).await;
    assert!(status(&host).is_none());
    assert_eq!(committed(&host), history);
    assert_eq!(provider.turn_requests().len(), 2);
    assert!(host.state.composer.is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn pause_only_stops_the_owned_foreground_goal_and_restart_never_reauthorizes_it() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("Done"), text_sse(DONE)]).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut runtime = Runtime::build(f.options().runtime_options()).await.unwrap();
    runtime.provider = Arc::new(super::aside::Duplex::default());
    let mut host = Host::new(runtime, f.options()).unwrap();
    host.rename_session(host.session_id, "Checked".into());
    type_line(&mut host, "/goal check progress").await;
    assert!(draw(&mut host).contains("Start once"));
    confirm(&mut host).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            host.drain_events();
            if host.state.stream_assistant.is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(host.state.composer.is_empty() && host.state.goal_active());
    assert!(!host.state.tab_switch_ready());
    palette(&mut host).await;
    assert!(draw(&mut host).contains("P Pause"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.goal_active());
    type_line(&mut host, "/goal pause").await;
    assert!(host.state.cancelling);
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
    assert!(!host.state.goal_active());
    assert!(host.state.composer.is_empty());
    let paused = status(&host).unwrap();
    assert_eq!(paused.objective, "check progress");
    assert!(!paused.complete);
    let id = host.session_id;
    drop(host);
    let mut host = test_host(&f).await;
    host.load_session(id).await;
    assert_eq!(status(&host), Some(paused));
    assert!(!host.state.busy && host.active_job.is_none());
    type_line(&mut host, "/goal resume").await;
    assert!(draw(&mut host).contains("Resume once"));
    assert!(provider.turn_requests().is_empty());
    confirm(&mut host).await;
    next_turn(&mut host).await;
    assert!(status(&host).unwrap().complete);
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn raw_goal_never_escapes_through_history_paste_queue_startup_or_legacy_templates() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_command("GoAl", "---\ndescription: legacy command\n---\noverride");
    f.write_command(
        "injection",
        "---\ndescription: command body\n---\n/gOal surprise",
    );
    f.write_command(
        "invokechild",
        "---\ndescription: subtask\nsubtask: true\n---\n/GOAL surprise",
    );
    let mut host = test_host(&f).await;
    assert_eq!(
        host.state
            .commands
            .iter()
            .filter(|row| row.name.eq_ignore_ascii_case("goal"))
            .count(),
        1
    );
    let line = "/goal complete this\nand check";
    host.submit_initial("  /GOAL complete this").await;
    assert!(host.state.composer.is_empty());
    assert!(host.state.overlay.is_none());
    for case in [
        "paste", "program", "history", "recall", "fast", "direct", "queue", "command", "child",
        "startup",
    ] {
        host.state.close_overlay();
        host.state.composer.clear();
        match case {
            "paste" => host.state.handle_paste(line),
            "program" => host.state.composer.set_text(line),
            "history" => {
                host.state.composer.inherit_prompt(line);
                assert!(host.state.composer.history_prev());
            }
            "recall" => {
                host.state.composer.record_prompt(line);
                assert!(host.state.composer.history_prev());
            }
            "queue" => {
                host.state.followups.begin(host.session_id, 42, false);
                host.state.composer.set_text(line);
                host.state.queue_draft(host.session_id, 42);
                assert!(host.state.queued().is_none());
                host.state.followups.pause();
            }
            "fast" => host.state.composer.set_text("/fast /goal unexpected"),
            "direct" => host.execute_effect(Effect::SendPrompt(line.into())).await,
            "command" => host_type(&mut host, "/injection expand this").await,
            "child" => host_type(&mut host, "/invokechild expand this").await,
            _ => host.submit_initial("/injection").await,
        }
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(
            !matches!(host.state.overlay, Overlay::Goal(_) | Overlay::Fast(_)),
            "{case}"
        );
        assert!(host.active_job.is_none() && !host.state.busy, "{case}");
        assert!(committed(&host).is_empty(), "{case}");
        assert!(status(&host).is_none(), "{case}");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn goal_pages_must_be_read_contiguously_and_resize_disarms_a_painted_review() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let objective = "check each item ".repeat(77);
    type_line(&mut host, &format!("/goal {objective}")).await;
    let small = super::fork_picker::draw(&mut host, 26, 6);
    assert!(small.contains("Resize"));
    confirm(&mut host).await;
    let frame = |host: &mut Host| super::fork_picker::draw(host, 64, 15);
    assert!(frame(&mut host).contains("PgDn to review"));
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(frame(&mut host).contains("Home to review"));
    confirm(&mut host).await;
    host_key_plain(&mut host, KeyCode::Home).await;
    for _ in 0..30 {
        if frame(&mut host).contains("Ctrl+Y Start") {
            break;
        }
        host_key_plain(&mut host, KeyCode::PageDown).await;
    }
    assert!(menu(&host).paint.complete);
    host.handle_terminal_event(Event::Resize(61, 12)).await;
    confirm(&mut host).await;
    assert!(frame(&mut host).contains("PgDn to review"));
    assert!(provider.turn_requests().is_empty());
    assert!(status(&host).is_none());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), format!("/goal {objective}"));
    provider.shutdown();
}

#[tokio::test]
async fn goal_rejects_hidden_auto_attachments_private_text_and_changed_scope_or_secrets() {
    let provider = MockAnthropic::start().await;
    for case in [
        "identity",
        "owner",
        "mode",
        "agent",
        "files",
        "policy",
        "auto",
        "credential",
        "stale draft",
        "worker",
        "hidden",
    ] {
        let f = TuiFixture::new(&provider.base_url);
        f.write_workspace_file("keep.pdf", "%PDF-1.7\nprivate body\n%%EOF");
        let mut host = test_host(&f).await;
        let line = "/goal check workspace";
        type_line(&mut host, line).await;
        assert!(draw(&mut host).contains("Ctrl+Y"));
        match case {
            "identity" => host.state.session_id = Some(Uuid::new_v4()),
            "owner" => host.state.workspace_root = f.workspace.join("foreign"),
            "mode" => host.state.mode = AgentMode::Plan,
            "agent" => host.state.active_agent = Some("stale".into()),
            "files" => {
                host.state
                    .pending_files
                    .append(&f.workspace.join("keep.pdf"))
                    .unwrap();
            }
            "policy" => f.write_global_config("[permissions]\nsubagent=\"deny\"\n"),
            "auto" => host.options.auto_approve = true,
            "credential" => f
                .paths
                .auth_store()
                .save_api_key("anthropic", "changed-credential")
                .unwrap(),
            "stale draft" => host.state.composer.set_text(line),
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            _ => host.active_job = Some(99),
        }
        confirm(&mut host).await;
        assert!(host.state.goal_run.is_none(), "{case}");
        assert_eq!(host.state.composer.text(), line, "{case}");
        assert_eq!(host.state.has_files(), case == "files", "{case}");
        assert!(committed(&host).is_empty(), "{case}");
        assert!(status(&host).is_none(), "{case}");
    }
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    for line in [
        "/goal tui-test-key",
        "/goal foo\u{202e}bar",
        "/goal /goal nested",
    ] {
        host.state.composer.clear();
        type_line(&mut host, line).await;
        assert!(host.state.displayed_goal().is_none());
        assert!(host.active_job.is_none());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn goal_editor_is_keyboard_only_and_keeps_the_unrelated_composer_out_of_the_request() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("Done"), text_sse(DONE)]).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.composer.set_text("separate draft");
    palette(&mut host).await;
    assert!(draw(&mut host).contains("New goal"));
    host.state.handle_paste("not an objective\n\u{19}");
    assert!(menu(&host).text.is_empty());
    host_type(&mut host, "Vef").await;
    host_key_plain(&mut host, KeyCode::Backspace).await;
    host_type(&mut host, "rify the build 🧰").await;
    host_key(&mut host, KeyCode::Enter, KeyModifiers::SHIFT).await;
    host_type(&mut host, "Check the suite").await;
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Ctrl+Y Start"));
    confirm(&mut host).await;
    next_turn(&mut host).await;
    assert_eq!(host.state.composer.text(), "separate draft");
    assert_eq!(status(&host).unwrap().objective, OBJECTIVE);
    assert!(provider.turn_requests().iter().all(
        |request| !request.contains("separate draft") && !request.contains("not an objective")
    ));
    provider.shutdown();
}

#[tokio::test]
async fn goal_receipt_is_required_to_consume_the_exact_unchanged_draft() {
    for replace in [false, true] {
        let provider = MockAnthropic::start_scripted(vec![text_sse("Done"), text_sse(DONE)]).await;
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let line = "/goal test the receipt";
        type_line(&mut host, line).await;
        assert!(draw(&mut host).contains("Ctrl+Y"));
        let effects = host.state.handle_key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
            Instant::now(),
        );
        let [Effect::Goal(ticket)] = effects.as_slice() else {
            panic!("missing decision");
        };
        // Dispatch synchronously, then change the chat before the spawned
        // runner gets its first poll on this single-thread test runtime.
        host.goal_action(*ticket);
        assert_eq!(host.state.composer.text(), line);
        if replace {
            save_paused(&host, "Newer owner");
            let message = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(message, Background::Turn { .. }));
            host.handle_background(message).await;
            assert!(provider.turn_requests().is_empty());
            assert!(committed(&host).is_empty());
            assert_eq!(status(&host).unwrap().objective, "Newer owner");
            assert!(!host
                .state
                .transcript
                .iter()
                .any(|entry| matches!(entry, TranscriptEntry::User { .. })));
        } else {
            // Identical content from an external replacement is a new draft.
            host.state.composer.set_text(line);
            next_turn(&mut host).await;
            assert_eq!(provider.turn_requests().len(), 2);
            assert_eq!(status(&host).unwrap().objective, "test the receipt");
        }
        assert!(!host.state.busy);
        assert_eq!(host.state.composer.text(), line);
        provider.shutdown();
    }
}

mod scroll;
