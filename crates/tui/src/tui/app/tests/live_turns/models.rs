use super::*;
use opencode_storage::repository::NewSession;

const MODEL: &str = "other-chat";
const PROVIDER: &str = "other-provider";

fn add_provider(fixture: &TuiFixture, other: &MockAnthropic, with_key: bool) {
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let mut catalog = std::fs::read_to_string(path).unwrap();
    catalog.push_str(&format!(
        r#"
[[providers]]
id = "{PROVIDER}"
kind = "anthropic"
base_url = "{}"
api_key_env = "TRUONGCODE_TEST_TAB_SECOND_PROVIDER"
[[models]]
id = "{MODEL}"
provider = "{PROVIDER}"
context_window = 100000
max_output = 4096
supports_thinking = true
input_cost_per_mtok = 0.8
output_cost_per_mtok = 1.6
"#,
        other.base_url.trim_end_matches('/')
    ));
    std::fs::write(path, catalog).unwrap();
    if with_key {
        fixture
            .paths
            .auth_store()
            .save_api_key(PROVIDER, "other-tab-auth")
            .unwrap();
    }
}

fn another(host: &Host, model: &str) -> Uuid {
    let runtime = &host.runtime;
    runtime
        .repository
        .create_session(
            &NewSession::new(&runtime.workspace_key, model)
                .with_title("Other chat")
                .with_mode(AgentMode::Plan),
        )
        .unwrap()
        .id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switching_between_live_provider_tabs_keeps_routes_questions_and_drafts_separate() {
    let left = MockAnthropic::start_scripted(vec![
        tool_use_sse("provider-one", "question", &question_args_one()),
        text_sse("first done"),
    ])
    .await;
    let right = MockAnthropic::start_scripted(vec![
        tool_use_sse("provider-two", "question", &question_args_one()),
        text_sse("second done"),
    ])
    .await;
    let f = TuiFixture::new(&left.base_url);
    add_provider(&f, &right, true);
    let mut host = test_host(&f).await;
    let first = host.session_id;
    let second = another(&host, MODEL);
    let lsp = host.runtime.lsp.clone();
    let broker = host.questions.clone();
    submit_draft(&mut host, "first unique provider request").await;
    host.state.composer.set_text("private first draft");
    host.execute_effect(Effect::LoadSession(second)).await;
    assert_eq!(host.session_id, second, "{}", rendered_screen(&host.state));
    assert_eq!(host.runtime.model.id, MODEL);
    assert_eq!(host.runner.config().model.provider, PROVIDER);
    assert_eq!(host.runtime.general_model.id, MODEL);
    assert_eq!(host.runtime.explore_model.id, "test-model");
    assert_eq!(host.runtime.mode, AgentMode::Plan);
    assert_eq!(host.options.model.as_deref(), Some(MODEL));
    assert!(Arc::ptr_eq(&host.runtime.lsp, &lsp));
    assert!(!Arc::ptr_eq(&host.questions, &broker));
    wait_for_tab(&mut host, first, true).await;
    submit_draft(&mut host, "second unique provider request").await;
    host.state.composer.set_text("private second draft");
    host.execute_effect(Effect::LoadSession(first)).await;
    assert_eq!(host.session_id, first);
    assert_eq!(host.runtime.model.id, "test-model");
    assert!(Arc::ptr_eq(&host.questions, &broker));
    assert_eq!(host.state.composer.text(), "private first draft");
    assert_eq!(
        host.state.pending_question.as_ref().unwrap().session_id,
        first
    );
    wait_for_tab(&mut host, second, true).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    host.drain_events();
    host.execute_effect(Effect::LoadSession(second)).await;
    assert_eq!(host.session_id, second);
    assert_eq!(host.state.composer.text(), "private second draft");
    assert_eq!(
        host.state.pending_question.as_ref().unwrap().session_id,
        second
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert!(host.live_tabs.is_empty());
    for (server, model, own, other) in [
        (&left, "test-model", "first unique", "second unique"),
        (&right, MODEL, "second unique", "first unique"),
    ] {
        let requests = server.turn_requests();
        assert_eq!(requests.len(), 2);
        for raw in requests {
            let body: serde_json::Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(body["model"], model);
            assert!(
                raw.contains(own)
                    && !raw.contains(other)
                    && !raw.contains("private first draft")
                    && !raw.contains("private second draft")
            );
        }
    }
    left.shutdown();
    right.shutdown();
}

#[tokio::test]
async fn idle_to_idle_model_switch_keeps_hidden_broker_alive_and_unavailable_models_keep_the_owner()
{
    let left = MockAnthropic::start_scripted(vec![
        tool_use_sse("provider-one", "question", &question_args_one()),
        text_sse("first done"),
    ])
    .await;
    let right = MockAnthropic::start().await;
    let f = TuiFixture::new(&left.base_url);
    add_provider(&f, &right, false);
    let mut host = test_host(&f).await;
    let first = host.session_id;
    let missing = another(&host, MODEL);
    let unknown = another(&host, "no-catalog-model");
    let cheap = another(&host, "test-cheap");
    submit_draft(&mut host, "check my first task").await;
    host.state.composer.set_text("preserve first");
    for id in [missing, unknown] {
        host.execute_effect(Effect::LoadSession(id)).await;
        assert_eq!(host.session_id, first);
        assert!(host.live_tabs.is_empty());
        assert_eq!(host.state.composer.text(), "preserve first");
    }
    let idle = new_tab(&mut host).await;
    wait_for_tab(&mut host, first, true).await;
    let original = host.live_tabs[&first].questions.clone();
    let lsp = host.runtime.lsp.clone();
    host.state.composer.set_text("preserve idle");
    host.execute_effect(Effect::LoadSession(cheap)).await;
    assert_eq!(host.session_id, cheap);
    assert_eq!(host.runtime.model.id, "test-cheap");
    assert!(Arc::ptr_eq(&lsp, &host.runtime.lsp));
    assert!(Arc::ptr_eq(&host.live_tabs[&first].questions, &original));
    assert!(host.live_tabs[&first].state.pending_question.is_some());
    host.execute_effect(Effect::LoadSession(idle)).await;
    assert_eq!(host.runtime.model.id, "test-model");
    assert_eq!(host.state.composer.text(), "preserve idle");
    host.execute_effect(Effect::LoadSession(first)).await;
    assert_eq!(host.session_id, first);
    assert_eq!(host.state.composer.text(), "preserve first");
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert!(right.turn_requests().is_empty());
    assert_eq!(left.turn_requests().len(), 2);
    left.shutdown();
    right.shutdown();
}

#[tokio::test]
async fn create_queue_and_idle_prompt_use_only_the_reviewed_destination_provider() {
    use super::super::session_control::{approve, request};
    use tokio::sync::oneshot;
    let left = MockAnthropic::start().await;
    let (arrived, first) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    let right = MockAnthropic::start_with_gate(
        vec![text_sse("first alternate reply")],
        Some((arrived, gate)),
    )
    .await;
    let f = TuiFixture::new(&left.base_url);
    add_provider(&f, &right, true);
    f.write_global_config("terminal_session_control = true");
    let mut host = test_host(&f).await;
    let source = host.session_id;
    host.rename_session(source, "Here".into());
    left.queue(tool_use_sse("make","session_control",&json!({
        "action":"create","title":"Other model","model":format!("{PROVIDER}/{MODEL}#high"),"prompt":"first for other model"
    })));
    submit_draft(&mut host, "open another chat").await;
    request(&mut host).await;
    approve(&mut host).await;
    let id = *host.live_tabs.keys().next().unwrap();
    assert_eq!(
        host.live_tabs[&id].runner.config().reasoning_effort,
        Some(opencode_core::ReasoningEffort::High)
    );
    tokio::time::timeout(Duration::from_secs(8), first)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    host.drain_events();
    let mut release = Some(release);
    for (wait, text) in [
        (true, "next for other model"),
        (false, "last for other model"),
    ] {
        left.queue(tool_use_sse(
            "deliver",
            "session_control",
            &json!({
                "action":"prompt","queue":wait,"text":text,"session_id":id
            }),
        ));
        submit_draft(&mut host, "forward another task").await;
        request(&mut host).await;
        super::super::excerpt::approval(&mut host).await;
        let view = super::super::fork_picker::draw(&mut host, 135, 48);
        assert!(
            view.contains(PROVIDER)
                && view.contains(MODEL)
                && view.contains("High")
                && view.contains(text),
            "{view}"
        );
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        if wait {
            assert_eq!(right.turn_requests().len(), 1);
            release.take().unwrap().send(()).unwrap();
            wait_for_tab(&mut host, id, false).await;
        }
        request(&mut host).await;
        assert_eq!(host.live_tabs[&id].runtime.model.id, MODEL);
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        wait_for_tab(&mut host, id, false).await;
        host.drain_events();
        assert_eq!(host.session_id, source);
        assert_eq!(host.runtime.model.id, "test-model");
    }
    assert_eq!(host.runtime.repository.load_messages(id).unwrap().len(), 6);
    assert_eq!(left.turn_requests().len(), 6);
    assert!(left
        .turn_requests()
        .iter()
        .all(|body| !body.contains("for other model") && !body.contains("first alternate reply")));
    let requests = right.turn_requests();
    assert_eq!(requests.len(), 3);
    for (body, sequence) in requests.iter().zip(["first", "next", "last"]) {
        assert!(body.contains(&format!("{sequence} for other model")));
        assert!(body.contains(&source.to_string()));
        assert!(!body.contains("forward another task"));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(body).unwrap()["model"],
            MODEL
        );
    }
    left.shutdown();
    right.shutdown();
}

#[tokio::test]
async fn a_missing_destination_key_never_falls_back_to_the_active_provider() {
    let left = MockAnthropic::start().await;
    let right = MockAnthropic::start().await;
    let f = TuiFixture::new(&left.base_url);
    add_provider(&f, &right, false);
    f.write_global_config("terminal_session_control=true");
    let mut host = test_host(&f).await;
    let source = host.session_id;
    left.queue(tool_use_sse(
        "make",
        "session_control",
        &json!({
            "action":"create","model":MODEL,"prompt":"unavailable receiver"
        }),
    ));
    submit_draft(&mut host, "ask first").await;
    super::super::session_control::request(&mut host).await;
    next_turn(&mut host).await;
    host.drain_events();
    assert_eq!(host.session_id, source);
    assert!(host.live_tabs.is_empty());
    assert!(host.state.pending_permission.is_none());
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    assert!(right.turn_requests().is_empty());
    assert_eq!(left.turn_requests().len(), 2);
    assert!(left
        .turn_requests()
        .iter()
        .all(|r| !r.contains("unavailable receiver")));
    left.shutdown();
    right.shutdown();
}
