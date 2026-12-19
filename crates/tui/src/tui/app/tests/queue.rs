use super::*;
use crossterm::event::KeyEventKind;
use opencode_core::permission::{PermissionAction, PermissionRequest};

fn display(host: &mut Host, width: u16, height: u16) -> String {
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn repeat(host: &mut Host, code: KeyCode) {
    let key = KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(host.state.handle_key(key, Instant::now()).is_empty());
}

fn waiting(host: &Host) -> Vec<&str> {
    host.state
        .queued()
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect()
}

async fn complete(host: &mut Host) {
    let done = synthetic_turn(host, TurnStopReason::Completed);
    host.handle_background(done).await;
}

#[tokio::test]
async fn review_pauses_drain_reorders_and_restores_without_replacing_edits() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.rename_session(host.session_id, "Named".into());
    submit_draft(&mut host, "initial request").await;
    for text in ["first waiting", "second waiting", "third waiting"] {
        queue_text(&mut host, text).await;
    }
    host.state.composer.set_text("keep private draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    workspace_shortcut(&mut host, 'q').await;
    let screen = display(&mut host, 110, 30);
    for label in ["Queued prompts", "3 paused", "Shift+↑↓", "third waiting"] {
        assert!(screen.contains(label), "{screen}");
    }
    assert!(!host.state.followups.running(host.session_id));
    host_key_plain(&mut host, KeyCode::Down).await;
    host_key(&mut host, KeyCode::Up, KeyModifiers::SHIFT).await;
    assert_eq!(
        waiting(&host),
        ["second waiting", "first waiting", "third waiting"]
    );
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(rendered_screen(&host.state).contains("Empty the draft"));
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(host.state.composer.text(), "keep private draft");
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert!(!host.state.busy && host.active_job.is_none());
    assert!(matches!(host.state.overlay, Overlay::Queue(_)));
    host.start_auto_resume_turn();
    assert!(host.active_job.is_none());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "keep private draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    host.state.composer.clear();
    submit_draft(&mut host, "/queue third").await;
    assert!(matches!(&host.state.overlay, Overlay::Queue(menu) if menu.matches == [2]));
    host_key(&mut host, KeyCode::Up, KeyModifiers::SHIFT).await;
    assert!(rendered_screen(&host.state).contains("Clear the filter"));
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), "third waiting");
    repeat(&mut host, KeyCode::Enter);
    assert!(host.state.overlay.is_none() && host.active_job.is_none());
    assert_eq!(waiting(&host), ["second waiting", "first waiting"]);
    assert_eq!(host.state.composer.history(), ["initial request"]);
    host_key_plain(&mut host, KeyCode::Enter).await;
    next_turn(&mut host).await;
    assert!(host.active_job.is_none());
    assert_eq!(waiting(&host), ["second waiting", "first waiting"]);
    let requests = endpoint.turn_requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].contains("third waiting"));
    for text in [
        "second waiting",
        "first waiting",
        "keep private draft",
        "/queue",
    ] {
        assert!(!requests[1].contains(text));
    }
    endpoint.shutdown();
}

#[tokio::test]
async fn delete_requires_a_visible_second_press_and_never_targets_a_changed_row() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_queue_job(&mut host);
    queue_text(&mut host, "one").await;
    queue_text(&mut host, "two").await;
    queue_text(&mut host, "three").await;
    submit_draft(&mut host, "/queue").await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert_eq!(waiting(&host), ["one", "two", "three"]);
    for (width, height) in [(1, 1), (9, 7), (30, 18)] {
        display(&mut host, width, height);
        host_key_plain(&mut host, KeyCode::Delete).await;
        assert_eq!(waiting(&host), ["one", "two", "three"]);
    }
    assert!(display(&mut host, 88, 24).contains("Del again"));
    repeat(&mut host, KeyCode::Delete);
    let old = press_key(&mut host.state, KeyCode::Delete).pop().unwrap();
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    display(&mut host, 88, 24);
    host.execute_effect(old.clone()).await;
    assert_eq!(waiting(&host), ["one", "two", "three"]);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key_plain(&mut host, KeyCode::Down).await;
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    display(&mut host, 88, 24);
    host.execute_effect(old.clone()).await;
    assert_eq!(waiting(&host), ["one", "two", "three"]);
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    host.execute_effect(old).await;
    assert_eq!(waiting(&host), ["one", "three"]);
    repeat(&mut host, KeyCode::Delete);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "three");
    assert_eq!(waiting(&host), ["one"]);
    complete(&mut host).await;
    workspace_shortcut(&mut host, 'q').await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    display(&mut host, 88, 24);
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(host.state.overlay.is_none() && host.state.queued().is_none());
    assert_eq!(host.state.composer.text(), "three");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn review_wins_the_turn_completion_race_and_blocks_stale_sends() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_queue_job(&mut host);
    queue_text(&mut host, "waiting").await;
    host.state.apply_event(&AgentEvent::TurnFinished {
        session_id: host.session_id,
        steps: 1,
        reason: TurnStopReason::Completed,
    });
    assert!(!host.state.busy && host.active_job.is_some());
    workspace_shortcut(&mut host, 'q').await;
    assert!(matches!(host.state.overlay, Overlay::Queue(_)));
    complete(&mut host).await;
    host.execute_effect(Effect::SendPrompt("stale send".into()))
        .await;
    host.execute_effect(Effect::ConfirmFast(Uuid::new_v4()))
        .await;
    assert!(host.active_job.is_none());
    assert_eq!(waiting(&host), ["waiting"]);
    assert!(host.state.composer.history().is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn automatic_drain_stops_on_mode_change_or_external_session_edits() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for case in ["upgrade", "model", "agent", "mode", "deleted"] {
        let mut host = test_host(&fixture).await;
        if case == "upgrade" {
            host_key_plain(&mut host, KeyCode::Tab).await;
            assert_eq!(host.state.mode, AgentMode::Plan);
        }
        prepare_queue_job(&mut host);
        queue_text(&mut host, "only as originally queued").await;
        let repo = host.runtime.repository.clone();
        let id = host.session_id;
        match case {
            "upgrade" => {
                host_key_plain(&mut host, KeyCode::Tab).await;
                assert_eq!(host.state.mode, AgentMode::Build);
            }
            "model" => {
                repo.update_session_model(id, "test-cheap").unwrap();
            }
            "agent" => {
                repo.set_session_agent(id, Some("changed")).unwrap();
            }
            "mode" => {
                repo.update_session_mode(id, AgentMode::Plan).unwrap();
            }
            "deleted" => assert!(repo.delete_session(id).unwrap()),
            _ => unreachable!(),
        }
        complete(&mut host).await;
        assert!(host.active_job.is_none(), "{case}");
        assert!(!host.state.followups.running(id));
        assert_eq!(waiting(&host), ["only as originally queued"]);
        assert!(host.state.composer.history().is_empty());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn filter_and_page_review_never_send_or_move_staged_files() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_queue_job(&mut host);
    let long = format!("private filter\n{}last line 🐚", "many lines\n".repeat(10));
    queue_text(&mut host, "other").await;
    queue_text(&mut host, &long).await;
    fixture.write_workspace_file("original.pdf", "%PDF-1.7\noriginal\n%%EOF");
    host.state
        .pending_files
        .append(&fixture.workspace.join("original.pdf"))
        .unwrap();
    submit_draft(&mut host, "/queue").await;
    host.state.handle_paste("private filter");
    assert!(!format!("{:?}", host.state.overlay).contains("private filter"));
    assert!(matches!(&host.state.overlay, Overlay::Queue(menu) if menu.matches == [1]));
    let first = display(&mut host, 87, 24);
    assert!(
        first.contains("1–9 of 12 lines") && !first.contains("last line"),
        "{first}"
    );
    host_key_plain(&mut host, KeyCode::PageDown).await;
    let second = display(&mut host, 87, 24);
    assert!(second.contains("last line 🐚"), "{second}");
    host_key_plain(&mut host, KeyCode::PageUp).await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    display(&mut host, 88, 24);
    host.state.handle_paste("unsafe\n/fast");
    assert!(rendered_screen(&host.state).contains("single line"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(rendered_screen(&host.state).contains("detach files"));
    assert_eq!(
        host.state.file_labels().next(),
        Some(("PDF", "original.pdf"))
    );
    assert!(host.state.composer.is_empty());
    assert_eq!(waiting(&host), ["other", long.as_str()]);
    host_key_plain(&mut host, KeyCode::Esc).await;
    complete(&mut host).await;
    host.state.pending_files = Default::default();
    host.state.composer.set_text(" @unfinished");
    host.state.refresh_completion_overlay();
    assert!(host.state.overlay.is_completion());
    workspace_shortcut(&mut host, 'q').await;
    host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), " @unfinished");
    assert!(host.state.overlay.is_completion());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn stale_effects_and_ineligible_owners_cannot_admit_or_take_a_prompt() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_queue_job(&mut host);
    for blocked in [" /fast hi", "!echo injected", "\n !echo later", " /new"] {
        queue_text(&mut host, blocked).await;
        assert!(host.state.queued().is_none());
        assert_eq!(host.state.composer.text(), blocked);
    }
    host.state.composer.set_text("private original");
    let old = press_key(&mut host.state, KeyCode::F(8)).pop().unwrap();
    assert!(!format!("{old:?}").contains("private original"));
    host.state.composer.set_text("replacement");
    host.execute_effect(old.clone()).await;
    assert!(host.state.queued().is_none());
    host.state.composer.set_text("private original");
    prepare_queue_job(&mut host);
    host.execute_effect(old).await;
    assert!(host.state.queued().is_none());
    host_key_plain(&mut host, KeyCode::F(8)).await;
    assert_eq!(waiting(&host), ["private original"]);
    workspace_shortcut(&mut host, 'q').await;
    let restore = press_key(&mut host.state, KeyCode::Enter).pop().unwrap();
    host.state.worker_parent = Some(Uuid::new_v4());
    host.execute_effect(restore.clone()).await;
    host.state.worker_parent = None;
    host.state.cancelling = true;
    host.execute_effect(restore.clone()).await;
    host.state.cancelling = false;
    host.state.user_shell = UserShell::Editing;
    host.execute_effect(restore.clone()).await;
    host.state.user_shell = UserShell::Off;
    host.turn_runner = None;
    host.execute_effect(restore.clone()).await;
    assert!(host.state.composer.is_empty());
    assert_eq!(waiting(&host), ["private original"]);
    host.turn_runner = Some(host.runner.clone());
    complete(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    let id = host.session_id;
    host.new_session();
    host.execute_effect(restore.clone()).await;
    assert!(host.state.queued().is_none() && host.state.composer.is_empty());
    host.load_session(id).await;
    workspace_shortcut(&mut host, 'q').await;
    host.execute_effect(restore).await;
    assert!(host.state.composer.is_empty());
    assert_eq!(waiting(&host), ["private original"]);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "private original");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn approval_question_and_secret_interrupt_review_and_disarm_automatic_followups() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for case in ["permission", "question", "secret"] {
        for review in [false, true] {
            let mut host = test_host(&fixture).await;
            let session_id = host.session_id;
            prepare_queue_job(&mut host);
            queue_text(&mut host, "must stay local").await;
            if review {
                workspace_shortcut(&mut host, 'q').await;
                host_key_plain(&mut host, KeyCode::Delete).await;
                display(&mut host, 88, 24);
            }
            let stale = if review {
                press_key(&mut host.state, KeyCode::Delete)
            } else {
                host.state.handle_key(
                    KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL),
                    Instant::now(),
                )
            };
            assert_eq!(stale.len(), 1);
            match case {
                "permission" => host.state.apply_event(&AgentEvent::PermissionRequested {
                    request: PermissionRequest {
                        id: Uuid::new_v4(),
                        session_id,
                        action: PermissionAction::Read,
                        target: "note.txt".into(),
                        description: None,
                    },
                }),
                "question" => host.state.present_question(PendingQuestion {
                    id: Uuid::new_v4(),
                    session_id,
                    call_id: "ask".into(),
                    created_at: 1,
                    questions: vec![crate::questions::QuestionPrompt {
                        question: "Which?".into(),
                        header: None,
                        options: Vec::new(),
                        multiple: false,
                        custom: true,
                    }],
                }),
                "secret" => host.state.present_secret_request(PendingSecretRequest {
                    id: Uuid::new_v4(),
                    session_id,
                    call_id: "env".into(),
                    created_at: 1,
                    name: "TEST_KEY".into(),
                    reason: None,
                    scope: EnvSecretScope::Project,
                }),
                _ => unreachable!(),
            }
            assert!(host.state.overlay.is_none());
            host.execute_effect(stale[0].clone()).await;
            host.state.pending_permission = None;
            host.state.clear_questions();
            host.state.clear_secret_requests();
            host.execute_effect(stale[0].clone()).await;
            assert!(host.state.composer.is_empty());
            complete(&mut host).await;
            assert!(host.active_job.is_none());
            assert_eq!(waiting(&host), ["must stay local"]);
        }
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
