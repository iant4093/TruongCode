//! Trusted origin, private editing and explicit delivery to a single server.

use super::*;
use crate::questions::{QuestionAnswerInput, QuestionError};
use crossterm::event::KeyEventKind;
use opencode_integrations::mcp::{McpForm, McpFormOrigin, McpFormOutcome, McpTransport};

fn request(tool: &str, schema: Value) -> Arc<McpForm> {
    Arc::new(
        McpForm::from_request(
            McpFormOrigin {
                server: "clock team".into(),
                tool: tool.into(),
                transport: McpTransport::StreamableHttp,
            },
            &json!({"message":"PRIVATE_CHOICE","requestedSchema":schema}),
        )
        .unwrap(),
    )
}

fn with_field(name: &str, spec: Value) -> Arc<McpForm> {
    request(
        "compare",
        json!({"type":"object","properties":{(name):spec},"required":[name]}),
    )
}

fn agreement() -> Arc<McpForm> {
    request("compare", json!({"type":"object","properties":{}}))
}

fn announce(host: &Host, form: Arc<McpForm>) -> tokio::task::JoinHandle<McpFormOutcome> {
    let handler = host.questions.form_handler();
    let session = host.session_id;
    tokio::spawn(async move { handler.ask(session, "same-call", form).await })
}

async fn key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
    pump_question_events(host);
}

async fn held(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        code,
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )))
    .await;
    pump_question_events(host);
}

fn paint(host: &mut Host) -> String {
    let screen = fork_picker::draw(host, 106, 32);
    let pending = host.questions.pending();
    let expected_tool = &pending[0].mcp.as_ref().unwrap().tool;
    assert!(screen.contains(&format!("Tool  {expected_tool}")));
    for label in [
        "MCP HTTP",
        "Server  clock team",
        "Answers go to this MCP server. Never enter secrets.",
    ] {
        assert!(screen.contains(label), "{label} - {screen}");
    }
    screen
}

async fn review(host: &mut Host) {
    assert!(paint(host).contains("Send to clock team"));
    key(host, KeyCode::Char('2')).await;
    key(host, KeyCode::Enter).await;
    assert!(!host.state.reviewing_questions());
    assert!(paint(host).contains("2 ◉ Send to clock team"));
    key(host, KeyCode::Enter).await;
    assert!(host.state.reviewing_questions());
    key(host, KeyCode::Enter).await;
    assert!(host.state.reviewing_questions());
    let review = paint(host);
    assert!(review.contains("MCP HTTP · Review") && review.contains("Enter send · Esc skip"));
}

#[tokio::test]
async fn mcp_form_typed_validation_preserves_input_and_requires_new_consent() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("keep my draft");
    let form = with_field("count", json!({"type":"integer","minimum":1}));
    let outcome = announce(&host, Arc::clone(&form));
    let pending = next_question_modal(&mut host).await;
    assert_eq!(pending.mcp.as_ref(), Some(&form.origin));
    let wire = serde_json::to_value(&pending).unwrap();
    assert_eq!(wire["mcp"]["server"], "clock team");
    assert_eq!(wire["mcp"]["tool"], "compare");
    assert_eq!(wire["mcp"]["transport"], "streamable_http");
    assert_eq!(
        serde_json::from_value::<crate::questions::PendingQuestion>(wire).unwrap(),
        pending
    );
    let answer = [
        QuestionAnswerInput {
            selected: vec![],
            custom: Some("0".into()),
        },
        QuestionAnswerInput {
            selected: vec![1],
            custom: None,
        },
    ];
    assert!(matches!(
        host.questions.answer(pending.id, &answer),
        Err(QuestionError::InvalidAnswer(_))
    ));
    assert_eq!(host.questions.pending().len(), 1);
    assert!(paint(&mut host).contains("Whole number, min 1"));
    key(&mut host, KeyCode::Char('0')).await;
    paint(&mut host);
    key(&mut host, KeyCode::Enter).await;
    review(&mut host).await;
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    assert_eq!(host.state.question_tab(), Some(0));
    let modal = host.state.pending_question.as_ref().unwrap();
    assert!(!modal.submitting);
    assert_eq!(modal.drafts[0].custom_text(), "0");
    assert!(!modal.drafts[1].has_answer());
    assert!(paint(&mut host).contains("Enter a number within the requested range"));
    key(&mut host, KeyCode::Backspace).await;
    key(&mut host, KeyCode::Char('7')).await;
    paint(&mut host);
    key(&mut host, KeyCode::Enter).await;
    assert!(paint(&mut host).contains("1 ○ Decline"));
    review(&mut host).await;
    held(&mut host, KeyCode::Enter).await;
    host.handle_terminal_event(Event::Paste("\n".to_owned()))
        .await;
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    paint(&mut host);
    key(&mut host, KeyCode::Enter).await;
    assert!(host.state.pending_question.is_none());
    let McpFormOutcome::Answered(values) = tokio::time::timeout(Duration::from_secs(5), outcome)
        .await
        .unwrap()
        .unwrap()
    else {
        panic!("missing answer")
    };
    assert_eq!(values.len(), 2);
    assert_eq!(values[0].custom.as_deref(), Some("7"));
    assert_eq!(values[1].selected, [1]);
    assert!(matches!(
        host.questions.answer(pending.id, &answer),
        Err(QuestionError::NotPending(_))
    ));
    assert_eq!(host.state.composer.text(), "keep my draft");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn mcp_form_rejects_stale_announcements_and_drop_erases_an_already_visible_form() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let wait = announce(&host, agreement());
    let QuestionEvent::Asked(pending) =
        tokio::time::timeout(Duration::from_secs(5), host.question_rx.recv())
            .await
            .unwrap()
            .unwrap()
    else {
        panic!("missing form")
    };
    let mut spoof = pending.clone();
    spoof.mcp.as_mut().unwrap().server = "other".into();
    host.handle_question_event(QuestionEvent::Asked(spoof));
    assert!(host.state.pending_question.is_none());
    host.handle_question_event(QuestionEvent::Asked(pending.clone()));
    assert!(paint(&mut host).contains("Send your agreement to clock team?"));
    review(&mut host).await;
    host.state
        .pending_question
        .as_mut()
        .unwrap()
        .mcp
        .as_mut()
        .unwrap()
        .server = "other".into();
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    wait.abort();
    assert!(wait.await.err().unwrap().is_cancelled());
    pump_question_events(&mut host);
    assert!(host.state.pending_question.is_none() && host.questions.pending().is_empty());
    host.handle_question_event(QuestionEvent::Asked(pending));
    assert!(host.state.pending_question.is_none());
    let wait = announce(&host, agreement());
    next_question_modal(&mut host).await;
    review(&mut host).await;
    let original = host.session_id;
    host.session_id = Uuid::new_v4();
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    host.session_id = original;
    key(&mut host, KeyCode::Esc).await;
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .unwrap()
            .unwrap(),
        McpFormOutcome::Skipped
    ));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn mcp_form_no_protected_answer_in_debug_or_delivery_even_after_review() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let wait = announce(&host, with_field("name", json!({"type":"string"})));
    next_question_modal(&mut host).await;
    paint(&mut host);
    // Synthetic key installed in this isolated fixture.
    let protected = "tui-test-key";
    host.handle_terminal_event(Event::Paste(protected.into()))
        .await;
    paint(&mut host);
    key(&mut host, KeyCode::Enter).await;
    review(&mut host).await;
    let modal = host.state.pending_question.as_ref().unwrap();
    let values = crate::questions::validate_answers(&modal.questions, &modal.answers()).unwrap();
    for debug in [
        format!("{modal:?}"),
        format!("{:?}", modal.answers()),
        format!("{values:?}"),
        format!("{:?}", host.questions),
    ] {
        assert!(!debug.contains(protected));
    }
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    let visible = paint(&mut host);
    assert!(visible.contains("Check for protected values"));
    assert_eq!(
        host.state.pending_question.as_ref().unwrap().drafts[0].custom_text(),
        protected
    );
    key(&mut host, KeyCode::Esc).await;
    key(&mut host, KeyCode::Esc).await;
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .unwrap()
            .unwrap(),
        McpFormOutcome::Skipped
    ));
    assert!(host.state.composer.is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn mcp_form_all_pages_include_the_same_exact_source_and_small_screens_block_delivery() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let tool = "calculate".repeat(7);
    let form = request(&tool, json!({"type":"object","properties":{}}));
    let wait = announce(&host, form);
    next_question_modal(&mut host).await;
    let tiny = fork_picker::draw(&mut host, 40, 8);
    assert!(tiny.contains("Resize to answer"));
    assert!(!tiny.contains("PRIVATE_CHOICE"));
    key(&mut host, KeyCode::Char('2')).await;
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    assert!(!host.state.reviewing_questions());
    let full = fork_picker::draw(&mut host, 106, 32);
    assert!(full.contains(&format!("Tool  {tool}")));
    review(&mut host).await;
    let page = fork_picker::draw(&mut host, 38, 14);
    assert!(!host.state.question_frame_ready());
    assert!(page.contains("MCP HTTP · Review"));
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    for _ in 0..20 {
        if host.state.question_frame_ready() {
            break;
        }
        key(&mut host, KeyCode::PageDown).await;
        let next = fork_picker::draw(&mut host, 38, 14);
        assert!(next.contains("Server  clock team"));
        assert!(next.contains("Never enter secrets."));
    }
    assert!(host.state.question_frame_ready());
    host.handle_terminal_event(Event::Resize(40, 20)).await;
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    fork_picker::draw(&mut host, 106, 32);
    key(&mut host, KeyCode::Enter).await;
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .unwrap()
            .unwrap(),
        McpFormOutcome::Answered(_)
    ));
    endpoint.shutdown();
}

#[path = "../../../../tests/support/mcp_form.rs"]
mod peer;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_form_routes_two_live_tabs_and_a_headless_runner_sharing_a_connection() {
    let provider = MockAnthropic::start_scripted(vec![
        tool_use_sse("same-call", "calendar_choose", &json!({})),
        tool_use_sse("same-call", "calendar_choose", &json!({})),
        tool_use_sse("same-call", "calendar_choose", &json!({})),
        text_sse("Headless ready"),
        text_sse("Second ready"),
        text_sse("First ready"),
    ])
    .await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&peer::config());
    let runtime = Runtime::build(fixture.options().runtime_options())
        .await
        .unwrap();
    assert_eq!(runtime.mcp.connected_servers(), ["calendar"]);
    let background = runtime.for_terminal_tab(AgentMode::Build).unwrap();
    let mut first = Host::new(runtime, fixture.options()).unwrap();
    let mut second = first.new_tab_host(None).unwrap();
    assert_ne!(first.session_id, second.session_id);
    submit_draft(&mut first, "Ask for a note").await;
    let a = next_question_modal(&mut first).await;
    submit_draft(&mut second, "Ask for another note").await;
    let b = next_question_modal(&mut second).await;
    assert_eq!(
        (a.session_id, b.session_id),
        (first.session_id, second.session_id)
    );
    assert_eq!(a.call_id, b.call_id);
    assert_ne!(a.id, b.id);
    assert_eq!(a.mcp, b.mcp);
    assert!(matches!(
        first.questions.skip(b.id),
        Err(QuestionError::NotPending(_))
    ));
    assert!(matches!(
        second.questions.skip(a.id),
        Err(QuestionError::NotPending(_))
    ));

    let session = background.create_session().unwrap();
    let runner = background.runner_for(&session);
    let done = tokio::time::timeout(Duration::from_secs(10), runner.run_turn("Headless"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.final_text.as_deref(), Some("Headless ready"));
    assert_eq!(first.questions.pending().len(), 1);
    assert_eq!(second.questions.pending().len(), 1);
    let second_screen = fork_picker::draw(&mut second, 110, 32);
    assert!(second_screen.contains("MCP stdio · Form"));
    assert!(second_screen.contains("Server  calendar") && second_screen.contains("Tool  choose"));
    assert!(second_screen.contains(peer::QUESTION));
    second
        .handle_terminal_event(Event::Paste(peer::ANSWER.into()))
        .await;
    fork_picker::draw(&mut second, 110, 32);
    key(&mut second, KeyCode::Enter).await;
    fork_picker::draw(&mut second, 110, 32);
    key(&mut second, KeyCode::Char('2')).await;
    fork_picker::draw(&mut second, 110, 32);
    key(&mut second, KeyCode::Enter).await;
    let review = fork_picker::draw(&mut second, 110, 32);
    assert!(review.contains(peer::ANSWER) && review.contains("Enter send"));
    key(&mut second, KeyCode::Enter).await;
    assert!(second.questions.pending().is_empty());
    assert_eq!(
        next_turn(&mut second).await.final_text.as_deref(),
        Some("Second ready")
    );
    assert_eq!(first.questions.pending().len(), 1);
    key(&mut first, KeyCode::Esc).await;
    key(&mut first, KeyCode::Esc).await;
    assert_eq!(
        next_turn(&mut first).await.final_text.as_deref(),
        Some("First ready")
    );
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 6);
    assert!(requests[3].contains("headless"));
    assert!(requests[4].contains("confirmed note"));
    assert!(requests[5].contains("declined note"));
    for private in [peer::QUESTION, peer::ANSWER, peer::STATE] {
        assert!(requests.iter().all(|r| !r.contains(private)));
        for id in [first.session_id, second.session_id, session.id] {
            let stored = background.repository.load_messages(id).unwrap();
            assert!(!serde_json::to_string(&stored).unwrap().contains(private));
        }
    }
    first.runtime.shutdown().await;
    provider.shutdown();
}
