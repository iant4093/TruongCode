use super::*;
use crate::tui::state::TabAction;

pub(super) async fn new_tab(host: &mut Host) -> Uuid {
    let before = host.session_id;
    host_key(host, KeyCode::Char('n'), KeyModifiers::CONTROL).await;
    assert_ne!(before, host.session_id, "{}", rendered_screen(&host.state));
    host.session_id
}

pub(super) async fn wait_for_tab(host: &mut Host, id: Uuid, waiting: bool) {
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            host.poll_live_tabs().await;
            match host.live_tabs.get(&id) {
                None if !waiting => return,
                None => panic!("tab finished instead of waiting for input"),
                Some(_) if waiting && host.state.tabs.running[&id].waiting() => return,
                Some(_) => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    })
    .await
    .expect("hidden turn reached the expected state");
}

async fn requested(provider: &MockAnthropic, count: usize) {
    tokio::time::timeout(Duration::from_secs(12), async {
        while provider.turn_requests().len() < count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("mock request reached the provider");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlapping_input_kinds_keep_queue_gating_until_the_last_one_resolves() {
    use crate::tui::tabs::RunState;
    use opencode_core::permission::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    let waiting = |host: &Host, state| {
        let activity = host.activity();
        assert_eq!(activity.state, state);
        assert_eq!(activity.waiting(), state != RunState::Running);
        assert!(!format!("{activity:?}").contains("PRIVATE"));
    };
    waiting(&host, RunState::Running);
    host.state.present_secret_request(PendingSecretRequest {
        id: Uuid::new_v4(),
        session_id,
        call_id: "env".into(),
        created_at: 1,
        name: "PRIVATE_VALUE".into(),
        reason: None,
        scope: EnvSecretScope::Project,
    });
    waiting(&host, RunState::Input);
    host.state.present_question(PendingQuestion {
        mcp: None,
        id: Uuid::new_v4(),
        session_id,
        call_id: "ask".into(),
        created_at: 1,
        questions: vec![crate::questions::QuestionPrompt {
            question: "PRIVATE_QUESTION".into(),
            header: None,
            options: Vec::new(),
            multiple: false,
            custom: true,
        }],
    });
    waiting(&host, RunState::Question);
    let id = Uuid::new_v4();
    host.state.present_permission(PermissionRequest {
        id,
        session_id,
        action: PermissionAction::Read,
        target: "PRIVATE_PATH".into(),
        description: None,
    });
    waiting(&host, RunState::Permission);
    host.state.apply_event(&AgentEvent::PermissionResolved {
        request_id: id,
        decision: PermissionDecision::Deny,
    });
    waiting(&host, RunState::Question);
    host.state.clear_questions();
    waiting(&host, RunState::Input);
    host.state.clear_secret_requests();
    waiting(&host, RunState::Running);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simultaneous_tab_signals_survive_a_hidden_failure_and_only_clear_on_their_own_visit() {
    use crate::tui::tabs::{RunState, Unread};
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse("one","bash",&json!({"command":"echo PRIVATE_COMMAND","description":"PRIVATE_DETAIL"})),
        tool_use_sse("two","question",&question_args_one()),
        sse("error",json!({"type":"error","error":{"type":"invalid_request_error","message":"PRIVATE_FAILURE"}})),
    ]).await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    use crate::tui::{
        display::TerminalStatus, tabs::TerminalResult,
        terminal::program_status::State as ProgramState,
    };
    host.state.view.terminal_status = TerminalStatus::Results;
    let permission = host.session_id;
    host.rename_session(permission, "First".into());
    submit_draft(&mut host, "request an action").await;
    let question = new_tab(&mut host).await;
    wait_for_tab(&mut host, permission, true).await;
    host.rename_session(question, "Second".into());
    submit_draft(&mut host, "ask a question").await;
    let failed = new_tab(&mut host).await;
    wait_for_tab(&mut host, question, true).await;
    host.rename_session(failed, "Third".into());
    submit_draft(&mut host, "return an error").await;
    let current = new_tab(&mut host).await;
    wait_for_tab(&mut host, failed, false).await;
    host.state.composer.set_text("keep this draft");
    let identity = host.state.tabs.find(failed).unwrap().identity();
    assert!(host
        .program_reports(true, false)
        .contains(&(identity, ProgramState::Unseen(TerminalResult::Error))));
    assert_eq!(
        host.state.tabs.running[&permission].state,
        RunState::Permission
    );
    assert_eq!(host.state.tabs.running[&question].state, RunState::Question);
    assert!(host.state.tabs.running[&permission].waiting());
    assert!(host.state.tabs.running[&question].waiting());
    assert!(!host.state.tabs.running.contains_key(&failed));
    assert_eq!(
        host.state.tabs.find(failed).unwrap().unread_kind,
        Some(Unread::Failed)
    );
    for vertical in [false, true] {
        host.state.view.vertical_tabs = vertical;
        host.state.view.tab_width = if vertical { 5 } else { 0 };
        let view = fork_picker::draw(&mut host, 112, 26);
        let expected = if vertical {
            [" 1!", " 2?", " 3×"]
        } else {
            [" 1 ! First", " 2 ? Second", " 3× Third"]
        };
        for marker in expected {
            assert!(view.contains(marker), "{marker} missing in {view}");
        }
        assert!(!view.contains("PRIVATE_") && !view.contains("Which area"));
    }
    host.state.browse_tabs(String::new(), None, false);
    let picker = fork_picker::draw(&mut host, 112, 26);
    for label in [
        "[permission]  First",
        "[question]  Second",
        "[failed]  Third",
    ] {
        assert!(picker.contains(label), "{label} missing in {picker}");
    }
    assert!(!picker.contains("PRIVATE_") && !picker.contains("Which area"));
    host.state.close_overlay();
    host.open_sessions();
    let manager = fork_picker::draw(&mut host, 112, 26);
    for label in ["[permission] First", "[question] Second", "[failed] Third"] {
        assert!(manager.contains(label), "{label} missing in {manager}");
    }
    assert!(!manager.contains("PRIVATE_") && !manager.contains("Which area"));
    let compact = fork_picker::draw(&mut host, 24, 16);
    for label in ["![BUILD] First", "?[BUILD] Second", "×[BUILD] Third"] {
        assert!(compact.contains(label), "{label} missing in {compact}");
    }
    host.state.close_overlay();
    host.tab_action(current, TabAction::Select(failed)).await;
    assert_eq!(host.session_id, failed);
    assert!(!host.state.tabs.find(failed).unwrap().unread());
    assert!(host
        .program_reports(true, false)
        .iter()
        .all(|(id, _)| *id != identity));
    assert_eq!(
        host.state.tabs.running[&permission].state,
        RunState::Permission
    );
    assert_eq!(host.state.tabs.running[&question].state, RunState::Question);
    host.tab_action(failed, TabAction::Select(current)).await;
    assert_eq!(host.state.composer.text(), "keep this draft");
    host.open_sessions();
    let manager = fork_picker::draw(&mut host, 112, 26);
    assert!(!manager.contains("[failed] Third"));
    assert!(manager.contains("[permission] First") && manager.contains("[question] Second"));
    host.state.close_overlay();
    assert_eq!(provider.turn_requests().len(), 3);
    host.execute_effect(Effect::Quit).await;
    assert!(host.live_tabs.is_empty());
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn question_can_wait_in_one_tab_while_another_finishes_first() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse("left-q", "question", &question_args_one()),
        text_sse("unique-right-answer"),
        text_sse("unique-left-answer"),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let left = host.session_id;
    let broker = Arc::clone(&host.questions);
    let engine = Arc::clone(&host.runtime.permission_engine);
    let lsp = Arc::clone(&host.runtime.lsp);
    submit_draft(&mut host, "unique-left-request").await;
    let runner = host.turn_runner.clone().unwrap();
    let job = host.active_job.unwrap();
    host.state.composer.set_text("private-left-draft");
    let right = new_tab(&mut host).await;
    assert!(!runner.is_cancelled());
    assert!(Arc::ptr_eq(&lsp, &host.runtime.lsp));
    assert!(!Arc::ptr_eq(&broker, &host.questions));
    assert!(!Arc::ptr_eq(&engine, &host.runtime.permission_engine));
    assert_eq!(host.live_tabs[&left].active_job, Some(job));
    assert!(host.state.tab_has_draft(left));
    assert!(host.state.composer.is_empty());
    wait_for_tab(&mut host, left, true).await;
    let left_question = host.live_tabs[&left]
        .state
        .pending_question
        .as_ref()
        .unwrap()
        .question_id;
    assert!(host.state.pending_question.is_none());
    assert!(host.state.tabs.find(left).unwrap().unread());
    assert!(!rendered_screen(&host.state).contains("Which area"));
    host.execute_effect(Effect::SkipQuestion {
        question_id: left_question,
    })
    .await;
    assert!(host.live_tabs[&left].state.pending_question.is_some());
    submit_draft(&mut host, "unique-right-request").await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert_eq!(host.session_id, right);
    assert!(!runner.is_cancelled());
    host.state.composer.set_text("right-draft");
    host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, left);
    assert_eq!(host.active_job, Some(job));
    assert!(!host.state.tabs.find(left).unwrap().unread());
    assert!(!host.state.tabs.running.contains_key(&left));
    assert!(host.activity().waiting());
    assert!(Arc::ptr_eq(&broker, &host.questions));
    assert!(Arc::ptr_eq(&engine, &host.runtime.permission_engine));
    assert_eq!(host.state.composer.text(), "private-left-draft");
    assert_eq!(
        host.state.pending_question.as_ref().unwrap().question_id,
        left_question
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert!(host.live_tabs.is_empty());
    assert!(host.state.tabs.running.is_empty());
    assert!(!host.activity().waiting());
    workspace_shortcut(&mut host, '2').await;
    assert_eq!(host.session_id, right);
    assert_eq!(host.state.composer.text(), "right-draft");
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[1].contains("unique-right-request"));
    assert!(!requests[1].contains("unique-left-request"));
    assert!(requests[2].contains("unique-left-request"));
    assert!(!requests[2].contains("unique-right-request"));
    assert!(requests
        .iter()
        .all(|body| !body.contains("private-left-draft")));
    provider.shutdown();
}

#[tokio::test]
async fn hidden_completion_drains_only_its_queue_and_preserves_both_drafts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    host.rename_session(first, "First".into());
    let second = new_tab(&mut host).await;
    host.rename_session(second, "Second".into());
    host.state.composer.set_text("draft at second");
    workspace_shortcut(&mut host, '1').await;
    submit_draft(&mut host, "first started").await;
    queue_text(&mut host, "follow-up for first").await;
    host.state.composer.set_text("keep first");
    workspace_shortcut(&mut host, '2').await;
    assert_eq!(host.session_id, second);
    assert!(host.state.queued().is_none());
    assert_eq!(host.state.tabs.running[&first].queued, 1);
    assert_eq!(host.state.composer.text(), "draft at second");
    requested(&provider, 1).await;
    host.state.composer.clear();
    submit_draft(&mut host, "second started").await;
    host.state.composer.set_text("keep second");
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    wait_for_tab(&mut host, first, false).await;
    assert!(host.state.tabs.find(first).unwrap().unread());
    assert_eq!(host.session_id, second);
    assert_eq!(host.state.composer.text(), "keep second");
    assert!(!host.state.busy);
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[1].contains("second started"));
    assert!(requests[2].contains("follow-up for first"));
    assert!(!requests[2].contains("second started"));
    assert!(requests
        .iter()
        .all(|body| !body.contains("keep first") && !body.contains("keep second")));
    workspace_shortcut(&mut host, '1').await;
    assert_eq!(host.session_id, first);
    assert_eq!(host.state.composer.text(), "keep first");
    assert!(!host.state.tabs.find(first).unwrap().unread());
    assert!(host.state.queued().is_none());
    provider.shutdown();
}

#[tokio::test]
async fn hidden_plan_turn_keeps_its_masked_prompt_and_cannot_be_closed_or_deleted() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse(
            "left-s",
            "request_secret",
            &secret_args("TAB_TEST_VALUE", Some("left-only-reason"), None),
        ),
        text_sse("skip accepted"),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.mode = AgentMode::Plan;
    host.execute_effect(Effect::SetMode(AgentMode::Plan)).await;
    let first = host.session_id;
    submit_draft(&mut host, "ask for a project token").await;
    let second = new_tab(&mut host).await;
    assert_eq!(host.state.mode, AgentMode::Plan);
    wait_for_tab(&mut host, first, true).await;
    assert!(host.state.pending_secret.is_none());
    assert!(host.secrets.pending().is_empty());
    assert!(!rendered_screen(&host.state).contains("left-only-reason"));
    assert!(host.state.tabs.running[&first].waiting());
    host.state.browse_tabs(String::new(), None, false);
    let screen = fork_picker::draw(&mut host, 110, 28);
    assert!(screen.contains("[needs input]"));
    for text in [
        "left-only-reason",
        "TAB_TEST_VALUE",
        "[secret]",
        "[question]",
        "[permission]",
    ] {
        assert!(!screen.contains(text), "{text} leaked in {screen}");
    }
    host.state.close_overlay();
    host.execute_effect(Effect::Tab {
        session: second,
        action: TabAction::Close(first),
    })
    .await;
    host.execute_effect(Effect::DeleteSession { id: first })
        .await;
    host.execute_effect(Effect::SwitchModel("test-cheap".into()))
        .await;
    assert!(host.state.tabs.find(first).is_some());
    assert_eq!(host.state.model_id, "test-model");
    assert!(host
        .runtime
        .repository
        .get_session(first)
        .unwrap()
        .is_some());
    host.execute_effect(Effect::LoadSession(first)).await;
    assert_eq!(host.session_id, first);
    assert_eq!(
        host.state.pending_secret.as_ref().unwrap().name,
        "TAB_TEST_VALUE"
    );
    host_secret_type(&mut host, "hidden-temporary-value").await;
    host.execute_effect(Effect::NewSession).await;
    assert_eq!(host.session_id, first);
    host_secret_key(&mut host, KeyCode::Esc, KeyModifiers::NONE).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert!(provider
        .turn_requests()
        .iter()
        .all(|body| !body.contains("hidden-temporary-value")));
    provider.shutdown();
}

#[tokio::test]
async fn hidden_permission_never_reaches_another_engine_and_quit_cancels_its_turn() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse(
            "left-bash",
            "bash",
            &json!({"command":"echo review", "description":"review"}),
        ),
        tool_use_sse("right-q", "question", &question_args_one()),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    submit_draft(&mut host, "ask before shell action").await;
    let runner = host.turn_runner.clone().unwrap();
    let second = new_tab(&mut host).await;
    wait_for_tab(&mut host, first, true).await;
    let request = host.live_tabs[&first]
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .request
        .clone();
    assert_eq!(request.session_id, first);
    assert!(host.state.pending_permission.is_none());
    assert!(
        !host
            .runtime
            .permission_engine
            .respond(request.id, PermissionDecision::Deny)
            .await
    );
    submit_draft(&mut host, "question for right").await;
    let second_runner = host.turn_runner.clone().unwrap();
    let question = next_question_modal(&mut host).await;
    assert_eq!(question.session_id, second);
    host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Cancelled);
    assert!(second_runner.is_cancelled());
    assert!(!runner.is_cancelled());
    assert_eq!(
        host.live_tabs[&first]
            .state
            .pending_permission
            .as_ref()
            .unwrap()
            .request
            .id,
        request.id
    );
    host.execute_effect(Effect::Quit).await;
    assert!(host.live_tabs.is_empty());
    assert!(runner.is_cancelled());
    assert_eq!(provider.turn_requests().len(), 2);
    provider.shutdown();
}

#[tokio::test]
async fn live_switch_refuses_mini_and_forged_jobs_and_retains_the_current_turn() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    submit_draft(&mut host, "start an ordinary chat").await;
    let job = host.active_job.unwrap();
    host.state.live_tab_job = Some(job.wrapping_add(1));
    host.execute_effect(Effect::NewSession).await;
    host.state.live_tab_job = Some(job);
    host.options.mini_replay = Some(4);
    host.execute_effect(Effect::NewSession).await;
    host.options.mini_replay = None;
    let worker = saved_session(&host, "subtask", Some(first));
    host.execute_effect(Effect::LoadSession(worker.id)).await;
    assert_eq!(host.session_id, first);
    assert!(host.live_tabs.is_empty());
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn externally_changed_hidden_chat_cancels_without_delivering_its_pending_question() {
    let provider = MockAnthropic::start_scripted(vec![tool_use_sse(
        "stale-question",
        "question",
        &question_args_one(),
    )])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    submit_draft(&mut host, "stale request").await;
    let runner = host.turn_runner.clone().unwrap();
    let second = new_tab(&mut host).await;
    wait_for_tab(&mut host, first, true).await;
    host.runtime
        .repository
        .update_session_model(first, "test-cheap")
        .unwrap();
    workspace_shortcut(&mut host, '1').await;
    assert_eq!(host.session_id, second);
    host.live_checked = None;
    assert!(host.poll_live_tabs().await);
    assert!(runner.is_cancelled());
    assert!(host.state.pending_question.is_none());
    assert!(host.live_tabs.is_empty());
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simultaneous_live_streams_keep_partial_text_and_finish_in_reverse_order() {
    use tokio::io::AsyncBufReadExt;
    use tokio::sync::oneshot;
    // Both HTTP responses remain open after the text delta. No sleeps are
    // used to order the responses, and neither provider can finish early.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (release_first, left) = oneshot::channel();
    let (release_second, right) = oneshot::channel();
    let server = tokio::spawn(async move {
        let mut tasks = Vec::new();
        for (prompt, reply, latch) in [
            ("overlap-left", "delta-left", left),
            ("overlap-right", "delta-right", right),
        ] {
            let (mut stream, _) = listener.accept().await.unwrap();
            tasks.push(tokio::spawn(async move {
                let mut reader = tokio::io::BufReader::new(&mut stream);
                let mut length = None;
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).await.unwrap() > 0);
                    if line == "\r\n" {break}
                    if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = Some(size.trim().parse::<usize>().unwrap());
                    }
                }
                let mut body = vec![0u8; length.unwrap()];
                reader.read_exact(&mut body).await.unwrap();
                assert!(String::from_utf8(body).unwrap().contains(prompt));
                let response = text_sse(reply);
                let split = response.find("event: content_block_stop").unwrap();
                let head = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", response.len());
                stream.write_all(head.as_bytes()).await.unwrap();
                stream.write_all(&response.as_bytes()[..split]).await.unwrap();
                stream.flush().await.unwrap();
                latch.await.unwrap();
                stream.write_all(&response.as_bytes()[split..]).await.unwrap();
                stream.shutdown().await.unwrap();
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
    });
    let fixture = TuiFixture::new(&url);
    let mut host = test_host(&fixture).await;
    let first = host.session_id;
    host.rename_session(first, "Left".into());
    submit_draft(&mut host, "overlap-left").await;
    wait_for_text(&mut host, "delta-left").await;
    let second = new_tab(&mut host).await;
    host.rename_session(second, "Right".into());
    submit_draft(&mut host, "overlap-right").await;
    wait_for_text(&mut host, "delta-right").await;
    assert!(!rendered_screen(&host.state).contains("delta-left"));
    workspace_shortcut(&mut host, '1').await;
    assert_eq!(host.session_id, first);
    assert!(host.state.busy && host.live_tabs[&second].state.busy);
    assert!(rendered_screen(&host.state).contains("delta-left"));
    assert!(!rendered_screen(&host.state).contains("delta-right"));
    release_second.send(()).unwrap();
    wait_for_tab(&mut host, second, false).await;
    assert!(host.state.busy);
    assert!(host.state.tabs.find(second).unwrap().unread());
    release_first.send(()).unwrap();
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    server.await.unwrap();
    assert_eq!(host.session_id, first);
    assert!(!rendered_screen(&host.state).contains("delta-right"));
    workspace_shortcut(&mut host, '2').await;
    assert!(rendered_screen(&host.state).contains("delta-right"));
    assert!(!rendered_screen(&host.state).contains("delta-left"));
}

async fn wait_for_text(host: &mut Host, text: &str) {
    tokio::time::timeout(Duration::from_secs(12), async {
        while !rendered_screen(&host.state).contains(text) {
            let event = host.events.recv().await.unwrap();
            host.handle_agent_event(event);
        }
    })
    .await
    .expect("received a partial SSE reply");
}

mod models;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parked_direct_steer_returns_only_to_its_chat_and_never_replaces_either_draft() {
    let (arrived, ready) = tokio::sync::oneshot::channel();
    let (_release, held) = tokio::sync::oneshot::channel();
    let provider =
        MockAnthropic::start_with_gate(vec![text_sse("unused")], Some((arrived, held))).await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let left = host.session_id;
    host.rename_session(left, "Left".into());
    submit_draft(&mut host, "test").await;
    tokio::time::timeout(Duration::from_secs(10), ready)
        .await
        .unwrap()
        .unwrap();
    host.state.composer.set_text("private instruction");
    host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
    assert!(host.state.composer.is_empty());
    host.state.composer.set_text("new left draft");
    let right = new_tab(&mut host).await;
    assert_eq!(host.live_tabs[&left].state.followups.direct_count(), 1);
    host.live_tabs[&left].runner.cancel();
    wait_for_tab(&mut host, left, false).await;
    assert!(host.state.followups.has_direct(left));
    assert!(host.state.steer_hint().is_none());
    host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
    assert!(host.state.composer.is_empty());
    assert!(!rendered_screen(&host.state).contains("private instruction"));
    host.state.composer.set_text("right draft");
    workspace_shortcut(&mut host, '1').await;
    assert_eq!(host.session_id, left);
    host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), "new left draft");
    host.state.composer.clear();
    assert!(host.state.tab_has_draft(left));
    host_key(&mut host, KeyCode::Char('s'), KeyModifiers::CONTROL).await;
    assert_eq!(host.state.composer.text(), "private instruction");
    assert!(host.state.queued().is_none());
    workspace_shortcut(&mut host, '2').await;
    assert_eq!(host.session_id, right);
    assert_eq!(host.state.composer.text(), "right draft");
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}
