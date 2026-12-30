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
async fn saved_session_destination_refuses_ambiguous_models_and_providers_without_losing_drafts() {
    let left = MockAnthropic::start().await;
    let right = MockAnthropic::start().await;
    for duplicate_provider in [false, true] {
        let fixture = TuiFixture::new(&left.base_url);
        add_provider(&fixture, &right, true);
        let path = fixture.paths.model_catalog.as_ref().unwrap();
        let mut catalog = std::fs::read_to_string(path).unwrap();
        if duplicate_provider {
            catalog.push_str(&format!(
                "\n[[providers]]\nid='{PROVIDER}'\nkind='anthropic'\nbase_url='{}'\napi_key_env='PRIVATE_CONFLICT_ENV'\n",
                left.base_url
            ));
        } else {
            catalog.push_str(&format!("\n[[models]]\nid='{MODEL}'\nprovider='anthropic'\ncontext_window=4096\nmax_output=512\n"));
        }
        std::fs::write(path, catalog).unwrap();
        let mut host = test_host(&fixture).await;
        let db = host.runtime.repository.clone();
        let first = host.session_id;
        let next = another(&host, MODEL);
        // Even automatic repair of a stale agent is a write to the rejected chat.
        db.set_session_agent(next, Some("unavailable-agent"))
            .unwrap();
        let owner = db.get_session(first).unwrap().unwrap();
        let destination = db.get_session(next).unwrap().unwrap();
        let broker = host.questions.clone();
        let runner = host.runner.config().provider.clone();
        let tabs = host.state.tabs.open.len();
        host.state.composer.set_text("private unsent draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        for from_tab in [false, true, false] {
            if from_tab {
                assert!(host.visit_tab(&owner, &destination).await.is_err());
            } else {
                host.execute_effect(Effect::LoadSession(next)).await;
            }
            assert_eq!(host.session_id, first);
            assert_eq!(host.state.session_id, Some(first));
            assert_eq!(host.state.tabs.open.len(), tabs);
            assert_eq!(host.state.composer.text(), "private unsent draft");
            assert_eq!(host.state.composer.cursor(), cursor);
            assert_eq!(host.runner.config().session_id, first);
            assert!(Arc::ptr_eq(&runner, &host.runner.config().provider));
            assert!(Arc::ptr_eq(&broker, &host.questions));
            assert_eq!(db.get_session(first).unwrap().as_ref(), Some(&owner));
            assert_eq!(db.get_session(next).unwrap().as_ref(), Some(&destination));
            assert_eq!(
                db.get_session_agent(next).unwrap().as_deref(),
                Some("unavailable-agent")
            );
            let screen = rendered_screen(&host.state);
            assert!(!screen.contains("PRIVATE_CONFLICT_ENV") && !screen.contains(PROVIDER));
        }
        let cheap = another(&host, "test-cheap");
        host.execute_effect(Effect::LoadSession(cheap)).await;
        assert_eq!(host.session_id, cheap);
        assert_eq!(host.runtime.model.id, "test-cheap");
        host.load_session(first).await;
        assert_eq!(host.state.composer.text(), "private unsent draft");
    }
    assert!(left.turn_requests().is_empty() && right.turn_requests().is_empty());
    left.shutdown();
    right.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_session_destination_requires_the_original_provider_and_a_working_key_before_switching(
) {
    let left = MockAnthropic::start().await;
    let right = MockAnthropic::start_scripted(vec![text_sse("right provider")]).await;
    let fixture = TuiFixture::new(&left.base_url);
    add_provider(&fixture, &right, false);
    let mut host = test_host(&fixture).await;
    let owner = host.session_id;
    let other = another(&host, MODEL);
    let catalog = fixture.paths.model_catalog.as_ref().unwrap();
    let original = std::fs::read_to_string(catalog).unwrap();
    let changed = original.replace(
        right.base_url.trim_end_matches('/'),
        left.base_url.trim_end_matches('/'),
    );
    assert_ne!(original, changed);
    host.state.composer.set_text("hold this draft");
    host.load_session(other).await;
    assert_eq!(host.session_id, owner);
    assert_eq!(host.state.composer.text(), "hold this draft");
    fixture
        .paths
        .auth_store()
        .save_api_key(PROVIDER, "restored-synthetic-key")
        .unwrap();
    std::fs::write(catalog, changed).unwrap();
    host.load_session(other).await;
    assert_eq!(host.session_id, owner);
    assert_eq!(host.state.composer.text(), "hold this draft");
    assert!(left.turn_requests().is_empty() && right.turn_requests().is_empty());
    std::fs::write(catalog, original).unwrap();
    host.load_session(other).await;
    assert_eq!(host.session_id, other);
    assert_eq!(host.runner.config().model.id, MODEL);
    assert_eq!(host.runtime.model.provider, PROVIDER);
    submit_draft(&mut host, "destination message").await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    host.load_session(owner).await;
    assert_eq!(host.state.composer.text(), "hold this draft");
    let requests = right.turn_requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("destination message"));
    assert!(!requests[0].contains("hold this draft"));
    assert!(left.turn_requests().is_empty());
    left.shutdown();
    right.shutdown();
}

#[tokio::test]
async fn saved_session_destination_recovers_a_missing_model_without_rewriting_it() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let source = host.session_id;
    let other = another(&host, "unknown-legacy-model");
    let db = host.runtime.repository.clone();
    let saved = db.get_session(other).unwrap().unwrap();
    host.state.composer.set_text("still here");
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let original = std::fs::read_to_string(path).unwrap();
    let changed = format!("{original}\n[[models]]\nid='test-model'\nprovider='anthropic'\ncontext_window=4096\nmax_output=512\n");
    std::fs::write(path, changed).unwrap();
    host.load_session(other).await;
    assert_eq!(host.session_id, source);
    assert_eq!(host.state.composer.text(), "still here");
    std::fs::write(path, original).unwrap();
    host.load_session(other).await;
    assert_eq!(host.session_id, other);
    assert_eq!(host.runner.config().model.id, "test-model");
    assert!(rendered_screen(&host.state).contains("Saved model unavailable"));
    assert_eq!(db.get_session(other).unwrap().unwrap(), saved);
    host.load_session(source).await;
    assert_eq!(host.state.composer.text(), "still here");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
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

const COACH: &str = "---\nmode: primary\nmodel: other-chat\ntools: read, edit, question\npermission:\n  edit: deny\n---\nPRIVATE COACH INSTRUCTIONS";

#[tokio::test]
async fn agent_selectors_choose_the_same_effort_for_handoff_primary_and_command_worker() {
    use opencode_core::ReasoningEffort::{High, Low, Medium};
    let provider = MockAnthropic::start().await;
    let fixture = variant_fixture(&provider.base_url);
    fixture.write_project_agent(
        "coach",
        &COACH
            .replace("primary", "all")
            .replace("other-chat", "anthropic/test-cheap#medium"),
    );
    for (name, child, model) in [
        ("reviewmain", false, None),
        ("reviewchild", true, None),
        ("reviewfast", true, Some("test-model#default")),
        ("reviewstrong", false, Some("test-cheap#high")),
    ] {
        command_route(&fixture, name, "coach", child, model);
    }
    let mut host = test_host(&fixture).await;
    let owner = host.session_id;
    let handoff = host
        .runtime
        .handoff_model("coach", "anthropic/test-model")
        .unwrap();
    assert_eq!(handoff.effective.id, "test-cheap");
    assert_eq!(handoff.effort, Some(Medium));
    assert_eq!(
        host.runtime
            .handoff_model("coach", "test-cheap#default")
            .unwrap()
            .effort,
        None
    );
    assert!(host
        .runtime
        .handoff_model("coach", "test-model#low")
        .is_err());
    for (prompt, model, budget, worker) in [
        ("/reviewmain subject", "test-cheap", Some(4096), false),
        ("/reviewchild subject", "test-cheap", Some(4096), true),
        ("/reviewfast subject", "test-model", None, true),
        // High requests 8192. The Anthropic fixture reserves at least one
        // output token for the visible answer within its 8192 token limit.
        ("/reviewstrong subject", "test-cheap", Some(8191), false),
    ] {
        provider.queue(text_sse("done"));
        submit_draft(&mut host, prompt).await;
        assert!(host.state.busy, "{prompt} {:?}", host.state.last_error);
        if worker {
            let id = next_subtask(&mut host).await;
            let child = host.runtime.repository.get_session(id).unwrap().unwrap();
            assert_eq!(child.parent_id, Some(owner));
            assert_eq!(child.model_id, model);
        } else {
            assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        }
        assert_eq!(host.session_id, owner);
        assert_eq!(host.runner.config().reasoning_effort, Some(Low));
        let body = request_json(provider.turn_requests().last().unwrap());
        assert_eq!(request_model(&body), model, "{prompt}");
        assert_eq!(
            body["thinking"]["budget_tokens"].as_u64(),
            budget,
            "{prompt}"
        );
        if prompt.starts_with("/reviewstrong") {
            assert_eq!(body["max_tokens"], 8192);
        }
    }
    submit_draft(&mut host, "/agent coach").await;
    assert_eq!(host.active_agent.as_deref(), Some("coach"));
    assert_eq!(host.runner.config().model.id, "test-cheap");
    assert_eq!(host.runner.config().reasoning_effort, Some(Medium));
    submit_draft(&mut host, "/effort high").await;
    assert_eq!(host.runner.config().reasoning_effort, Some(High));
    submit_draft(&mut host, "/agent build").await;
    submit_draft(&mut host, "/agent coach").await;
    assert_eq!(host.runner.config().reasoning_effort, Some(High));
    assert_eq!(provider.turn_requests().len(), 4);
}

#[tokio::test]
async fn agent_selectors_keep_invalid_variants_and_live_literal_collisions_out_of_chats() {
    let provider = MockAnthropic::start().await;
    let fixture = variant_fixture(&provider.base_url);
    let selector = "anthropic/test-model#high";
    for (name, model) in [
        ("literal", selector),
        ("empty", "test-model#"),
        ("unbounded", "test-model#persistent"),
        ("invalid", "test-model#bogus"),
    ] {
        fixture.write_project_agent(name, &COACH.replace("other-chat", model));
    }
    let mut host = test_host(&fixture).await;
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let original = std::fs::read_to_string(path).unwrap();
    let literal = "\n[[models]]\nid='anthropic/test-model#high'\nprovider='anthropic'\ncontext_window=8192\nmax_output=2048\n";
    std::fs::write(path, format!("{original}{literal}")).unwrap();
    let before = host.runtime.repository.list_sessions().unwrap();
    for name in ["literal", "empty", "unbounded", "invalid"] {
        for effect in host.state.switch_agent(name) {
            host.execute_effect(effect).await;
        }
        assert!(host.active_agent.is_none(), "{name}");
        assert_eq!(host.runtime.repository.list_sessions().unwrap(), before);
        assert!(host
            .runtime
            .repository
            .get_session_agent(host.session_id)
            .unwrap()
            .is_none());
        assert!(host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap()
            .is_empty());
    }
    let mut fresh = test_host(&fixture).await;
    submit_draft(&mut fresh, "/agent literal").await;
    assert_eq!(fresh.active_agent.as_deref(), Some("literal"));
    assert_eq!(fresh.runner.config().model.id, selector);
    assert_eq!(fresh.runner.config().reasoning_effort, None);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn command_selectors_apply_effort_to_the_actual_primary_or_worker_then_restore_the_chat() {
    let provider = MockAnthropic::start().await;
    let fixture = variant_fixture(&provider.base_url);
    for (name, role, subtask, model) in [
        ("deepcheck", "coach", false, "anthropic/test-model#high"),
        ("fastcheck", "general", true, "anthropic/test-cheap#medium"),
        ("defaultcheck", "build", false, "test-model#default"),
    ] {
        command_route(&fixture, name, role, subtask, Some(model));
    }
    let mut host = test_host(&fixture).await;
    let owner = host.session_id;
    let db = host.runtime.repository.clone();
    for (prompt, model, budget) in [
        ("/deepcheck primary", "test-model", Some(8192)),
        ("/fastcheck child", "test-cheap", Some(4096)),
        ("/defaultcheck default", "test-model", None),
        ("plain follow up", "test-model", Some(2048)),
    ] {
        provider.queue(text_sse("answer"));
        submit_draft(&mut host, prompt).await;
        assert!(host.state.busy, "{prompt} {:?}", host.state.last_error);
        if prompt.starts_with("/fastcheck") {
            let worker = next_subtask(&mut host).await;
            let child = db.get_session(worker).unwrap().unwrap();
            assert_eq!(child.parent_id, Some(owner));
            assert_eq!(child.model_id, model);
        } else {
            assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        }
        let body = request_json(provider.turn_requests().last().unwrap());
        assert_eq!(request_model(&body), model, "{prompt}");
        assert_eq!(
            body["thinking"]["budget_tokens"].as_u64(),
            budget,
            "{prompt}"
        );
        assert_eq!(host.session_id, owner);
        assert_eq!(
            db.get_session(owner).unwrap().unwrap().model_id,
            "test-model"
        );
        assert!(db.get_session_agent(owner).unwrap().is_none());
        assert_eq!(
            host.runner.config().reasoning_effort,
            Some(opencode_core::ReasoningEffort::Low)
        );
    }
    assert_eq!(provider.turn_requests().len(), 4);
    provider.shutdown();
}

#[tokio::test]
async fn command_selectors_bind_literal_hash_ids_and_refuse_new_shadows_or_unknown_efforts() {
    let provider = MockAnthropic::start().await;
    let fixture = variant_fixture(&provider.base_url);
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let literal = "\n[[models]]\nid='anthropic/test-model#high'\nprovider='anthropic'\ncontext_window=8192\nmax_output=2048\n";
    let original = std::fs::read_to_string(path).unwrap();
    let shadowed = format!("{original}{literal}");
    let selector = "anthropic/test-model#high";
    for (name, model) in [
        ("badvariant", "test-model#unknown"),
        ("emptyvariant", "test-model#"),
        ("keepgoing", "test-model#persistent"),
        ("badprovider", "missing/test-model#high"),
        ("shadowcheck", selector),
    ] {
        command_route(&fixture, name, "general", true, Some(model));
    }
    let mut host = test_host(&fixture).await;
    let db = host.runtime.repository.clone();
    let before = db.list_sessions().unwrap();
    std::fs::write(path, &shadowed).unwrap();
    for name in [
        "badvariant",
        "emptyvariant",
        "keepgoing",
        "badprovider",
        "shadowcheck",
    ] {
        let draft = format!("/{name} retained");
        submit_draft(&mut host, &draft).await;
        assert!(!host.state.busy, "{name}");
        let Some(TranscriptEntry::Notice {
            kind: NoticeKind::Error,
            text: error,
        }) = host.state.transcript.last()
        else {
            panic!("Missing rejection notice for {name}");
        };
        assert!(error.contains(&format!("/{name}")), "{error}");
        let reason = match name {
            "badprovider" => "not in the current catalog",
            "shadowcheck" => "model or provider changed",
            _ => "Unsupported reasoning variant",
        };
        assert!(error.contains(reason), "{name}: {error}");
        if name == "badprovider" {
            assert!(error.contains("Cannot run"));
        } else {
            assert!(host.state.last_error.as_deref().unwrap().contains(reason));
        }
        assert_eq!(db.list_sessions().unwrap(), before);
        assert_eq!(host.state.composer.text(), draft);
        host.state.composer.clear();
        host.state.overlay = Overlay::None;
    }
    assert!(provider.turn_requests().is_empty());
    let reopened = test_host(&fixture).await;
    let command = reopened.runtime.command_model(selector).unwrap();
    assert_eq!(command.model.id, selector);
    std::fs::write(path, original).unwrap();
    assert!(reopened.runtime.command_model(selector).is_err());
    provider.shutdown();
}

fn command_route(fixture: &TuiFixture, name: &str, agent: &str, child: bool, model: Option<&str>) {
    let model = model.map(|id| format!("model: {id}\n")).unwrap_or_default();
    fixture.write_command(
        name,
        &format!("---\nagent: {agent}\nsubtask: {child}\n{model}---\nInspect $ARGUMENTS"),
    );
}

#[tokio::test]
async fn command_agent_rejects_ambiguous_and_stale_choices_before_child_creation_or_redo_loss() {
    let left = MockAnthropic::start().await;
    let right = MockAnthropic::start().await;
    for (provider, changed) in [(false, false), (true, true)] {
        let f = TuiFixture::new(&left.base_url);
        add_provider(&f, &right, true);
        f.write_workspace_file("opencode.toml", &format!("default_model='test-model'\n[agents.explore]\nmodel='{MODEL}'\n[agents.general]\nmodel='{MODEL}'\n"));
        f.write_project_agent("coach", &COACH.replace("primary", "all"));
        f.write_project_agent("helper", &COACH.replace("primary", "subagent"));
        for (name, agent, child) in [
            ("coachmain", "coach", false),
            ("coachchild", "coach", true),
            ("helperchild", "helper", true),
            ("lookaround", "explore", true),
            ("generalchild", "general", true),
        ] {
            command_route(&f, name, agent, child, None);
        }
        command_route(&f, "changedmain", "build", false, Some("test-cheap"));
        command_route(&f, "changedchild", "coach", true, Some("test-cheap"));
        let path = f.paths.model_catalog.as_ref().unwrap();
        let catalog = std::fs::read_to_string(path).unwrap();
        let conflict = duplicate_coach_route(&catalog, &left, provider);
        if !changed {
            std::fs::write(path, &conflict).unwrap();
        }
        let mut host = test_host(&f).await;
        let tracked = seed_shell_redo(&host, &f).await;
        let child = Uuid::new_v4();
        host.turn_children.insert(child);
        let db = host.runtime.repository.clone();
        let before = db.list_sessions().unwrap();
        std::fs::write(
            path,
            conflict.replace("max_output = 8192", "max_output = 4096"),
        )
        .unwrap();
        for name in [
            "coachmain",
            "coachchild",
            "helperchild",
            "lookaround",
            "generalchild",
            "changedmain",
            "changedchild",
        ] {
            let draft = format!("/{name} unsent");
            submit_draft(&mut host, &draft).await;
            assert_eq!(host.state.composer.text(), draft);
            assert!(!host.state.busy && host.active_job.is_none());
            assert!(host.turn_runner.is_none() && host.subtask.is_none());
            assert!(host.turn_children.contains(&child));
            let error = host.state.last_error.as_deref().unwrap();
            assert_eq!(
                error,
                if name.starts_with("changed") {
                    "The command model or provider changed. Reload the project and retry."
                } else {
                    "Duplicate model or provider IDs. Check the agent model and reload."
                }
            );
            assert_eq!(db.list_sessions().unwrap(), before);
            assert!(db.load_messages(host.session_id).unwrap().is_empty());
            assert!(db.get_session_agent(host.session_id).unwrap().is_none());
            assert_shell_redo(&host, &tracked, true);
            assert!(left.turn_requests().is_empty() && right.turn_requests().is_empty());
            host.state.composer.clear();
            host.state.overlay = Overlay::None;
        }
    }
    left.shutdown();
    right.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_agent_uses_the_declared_route_or_explicit_override_and_warns_before_fallback() {
    for (available, key, explicit) in [
        (true, true, false),
        (true, true, true),
        (false, false, false),
        (true, false, false),
    ] {
        let left = MockAnthropic::start().await;
        let right = MockAnthropic::start().await;
        let f = TuiFixture::new(&left.base_url);
        if available {
            add_provider(&f, &right, key);
        }
        if explicit {
            let path = f.paths.model_catalog.as_ref().unwrap();
            let original = std::fs::read_to_string(path).unwrap();
            std::fs::write(path, duplicate_coach_route(&original, &left, false)).unwrap();
        }
        f.write_project_agent("coach", &COACH.replace("primary", "all"));
        let model = explicit.then_some("test-cheap");
        command_route(&f, "coachmain", "coach", false, model);
        command_route(&f, "coachchild", "coach", true, model);
        let mut host = test_host(&f).await;
        let parent = host.session_id;
        let db = host.runtime.repository.clone();
        let (used, unused, expected) = if explicit {
            (&left, &right, "test-cheap")
        } else if key {
            (&right, &left, MODEL)
        } else {
            (&left, &right, "test-model")
        };
        for (count, name) in [(1, "coachmain"), (2, "coachchild")] {
            used.queue(text_sse("done"));
            submit_draft(&mut host, &format!("/{name} sample")).await;
            assert!(host.state.busy);
            let notices = host.state.transcript.iter().filter(|item| matches!(item, TranscriptEntry::Notice{kind:NoticeKind::Warning,text} if text == AGENT_MODEL_FALLBACK)).count();
            assert_eq!(notices, if key { 0 } else { count });
            if count == 1 {
                assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
            } else {
                let id = next_subtask(&mut host).await;
                assert_eq!(host.state.last_stop, Some(TurnStopReason::Completed));
                let child = db.get_session(id).unwrap().unwrap();
                assert_eq!(child.parent_id, Some(parent));
                assert_eq!(child.model_id, expected);
                assert_eq!(db.get_session_agent(id).unwrap().as_deref(), Some("coach"));
            }
            assert!(unused.turn_requests().is_empty());
            let requests = used.turn_requests();
            assert_eq!(requests.len(), count);
            let body = request_json(requests.last().unwrap());
            assert_eq!(request_model(&body), expected);
            assert!(system_text(&body).contains("PRIVATE COACH INSTRUCTIONS"));
            assert_eq!(
                db.get_session(parent).unwrap().unwrap().model_id,
                "test-model"
            );
            assert!(db.get_session_agent(parent).unwrap().is_none());
            assert_eq!(host.runner.config().model.id, "test-model");
        }
        left.shutdown();
        right.shutdown();
    }
}

#[tokio::test]
async fn command_agent_review_binds_declaration_policy_and_provider_even_if_model_id_stays_the_same(
) {
    let left = MockAnthropic::start().await;
    let right = MockAnthropic::start().await;
    let f = TuiFixture::new(&left.base_url);
    add_provider(&f, &right, true);
    let review = || async {
        let runtime = Runtime::build(f.options().runtime_options()).await.unwrap();
        runtime.review_agent_model("coach").unwrap()
    };
    f.write_project_agent("coach", &COACH.replace("model: other-chat\n", ""));
    let inherited = review().await;
    assert!(!inherited.uses_fallback());
    f.write_project_agent("coach", COACH);
    let chosen = review().await;
    assert!(!chosen.uses_fallback());
    assert!(inherited != chosen);
    assert!(chosen == review().await);
    f.write_project_agent("coach", &COACH.replace("edit: deny", "edit: ask"));
    assert!(chosen != review().await);
    f.write_project_agent("coach", COACH);
    let path = f.paths.model_catalog.as_ref().unwrap();
    let original = std::fs::read_to_string(path).unwrap();
    std::fs::write(
        path,
        original.replace("provider = \"other-provider\"", "provider = \"anthropic\""),
    )
    .unwrap();
    assert!(chosen != review().await);
    assert!(left.turn_requests().is_empty() && right.turn_requests().is_empty());
    left.shutdown();
    right.shutdown();
}

fn saved_coach(host: &Host, model: &str) -> SessionRecord {
    host.runtime
        .repository
        .create_session_with_settings(
            &NewSession::new(&host.runtime.workspace_key, model).with_title("Destination"),
            Some("coach"),
            None,
        )
        .unwrap()
}

fn duplicate_coach_route(original: &str, other: &MockAnthropic, provider: bool) -> String {
    if provider {
        format!("{original}\n[[providers]]\nid='{PROVIDER}'\nkind='anthropic'\nbase_url='{}'\napi_key_env='PRIVATE_CONFLICT_ENV'\n", other.base_url)
    } else {
        format!("{original}\n[[models]]\nid='{MODEL}'\nprovider='anthropic'\ncontext_window=4096\nmax_output=512\n")
    }
}

#[tokio::test]
async fn agent_switch_rejects_conflicts_before_overwriting_the_draft_effort_or_sidecar() {
    use opencode_core::ReasoningEffort::High;
    let left = MockAnthropic::start().await;
    let right = MockAnthropic::start().await;
    for (duplicate_provider, changed) in [(false, false), (true, false), (true, true)] {
        let f = variant_fixture(&left.base_url);
        add_provider(&f, &right, true);
        f.write_project_agent("conflict", COACH);
        let path = f.paths.model_catalog.as_ref().unwrap();
        let original = std::fs::read_to_string(path).unwrap();
        let duplicate = duplicate_coach_route(&original, &left, duplicate_provider);
        if !changed {
            std::fs::write(path, &duplicate).unwrap();
        }
        let mut host = test_host(&f).await;
        // Unrelated conflicts must not interfere with the live selection.
        submit_draft(&mut host, "/agent coach").await;
        submit_draft(&mut host, "/effort high").await;
        assert_eq!(host.active_agent.as_deref(), Some("coach"));
        assert_eq!(host.runner.config().reasoning_effort, Some(High));
        if changed {
            std::fs::write(path, &duplicate).unwrap();
        }
        let db = host.runtime.repository.clone();
        let owner = db.get_session(host.session_id).unwrap().unwrap();
        let runner = host.runner.config().provider.clone();
        let policy = host.runner.config().permission_requester.clone();
        host.state.composer.set_text("Keep this draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        for effect in host.state.switch_agent("conflict") {
            host.execute_effect(effect).await;
        }
        assert_eq!(host.state.composer.text(), "Keep this draft");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.active_agent.as_deref(), Some("coach"));
        assert_eq!(host.state.active_agent, host.active_agent);
        assert_eq!(host.runner.config().model.id, "test-cheap");
        assert_eq!(host.runner.config().reasoning_effort, Some(High));
        assert!(Arc::ptr_eq(&runner, &host.runner.config().provider));
        assert!(Arc::ptr_eq(
            &policy,
            &host.runner.config().permission_requester
        ));
        assert_eq!(db.get_session_agent(owner.id).unwrap(), host.active_agent);
        assert_eq!(db.get_session(owner.id).unwrap().unwrap(), owner);
        assert_eq!(
            db.session_effort(&owner, "coach", "test-cheap").unwrap(),
            Some(Some(High))
        );
        assert!(db.load_messages(owner.id).unwrap().is_empty());
        let screen = rendered_screen(&host.state);
        assert!(
            screen.contains("Duplicate model or provider IDs"),
            "{screen}"
        );
        for secret in [
            "PRIVATE COACH INSTRUCTIONS",
            "PRIVATE_CONFLICT_ENV",
            PROVIDER,
            MODEL,
        ] {
            assert!(!screen.contains(secret), "{screen}");
        }
        host.switch_agent(None);
        assert!(host.active_agent.is_none());
        assert!(db.get_session_agent(owner.id).unwrap().is_none());
    }
    assert!(left.turn_requests().is_empty() && right.turn_requests().is_empty());
    left.shutdown();
    right.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_switch_warns_on_automatic_fallback_and_keeps_an_available_override() {
    for (available, key) in [(false, false), (true, false), (true, true)] {
        let left = MockAnthropic::start_scripted(vec![text_sse("left")]).await;
        let right = MockAnthropic::start_scripted(vec![text_sse("right")]).await;
        let f = TuiFixture::new(&left.base_url);
        if available {
            add_provider(&f, &right, key);
        }
        f.write_project_agent("coach", COACH);
        let mut host = test_host(&f).await;
        submit_draft(&mut host, "/agent coach").await;
        let screen = rendered_screen(&host.state);
        assert_eq!(screen.contains("Agent model unavailable"), !key, "{screen}");
        assert!(!screen.contains("PRIVATE COACH INSTRUCTIONS"));
        if !key {
            assert!(screen.contains("Using the selected chat model."));
            assert!(!screen.contains(PROVIDER) && !screen.contains(MODEL));
        }
        assert_eq!(host.active_agent.as_deref(), Some("coach"));
        assert_eq!(
            host.runtime
                .repository
                .get_session_agent(host.session_id)
                .unwrap(),
            host.active_agent
        );
        assert!(left.turn_requests().is_empty() && right.turn_requests().is_empty());
        submit_draft(&mut host, "use the selected guide").await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        let (used, unused) = if key {
            (&right, &left)
        } else {
            (&left, &right)
        };
        assert!(unused.turn_requests().is_empty());
        let requests = used.turn_requests();
        assert_eq!(requests.len(), 1);
        let body = request_json(&requests[0]);
        assert_eq!(request_model(&body), if key { MODEL } else { "test-model" });
        assert!(system_text(&body).contains("PRIVATE COACH INSTRUCTIONS"));
        left.shutdown();
        right.shutdown();
    }
}

#[tokio::test]
async fn saved_primary_override_rejects_duplicate_models_or_providers_even_when_the_chat_model_is_unique(
) {
    let left = MockAnthropic::start().await;
    let right = MockAnthropic::start().await;
    for (provider, selected) in [(false, "test-model"), (true, "test-cheap")] {
        let f = TuiFixture::new(&left.base_url);
        add_provider(&f, &right, true);
        f.write_project_agent("coach", COACH);
        let path = f.paths.model_catalog.as_ref().unwrap();
        let original = std::fs::read_to_string(path).unwrap();
        std::fs::write(path, duplicate_coach_route(&original, &left, provider)).unwrap();
        let mut host = test_host(&f).await;
        let db = host.runtime.repository.clone();
        let source = db.get_session(host.session_id).unwrap().unwrap();
        let target = saved_coach(&host, selected);
        let saved = db.list_sessions().unwrap();
        let runner = host.runner.config().provider.clone();
        host.state.composer.set_text("unsent local draft");
        host.state.composer.move_left();
        let cursor = host.state.composer.cursor();
        host.load_session(target.id).await;
        assert_eq!(host.session_id, source.id);
        assert!(host.visit_tab(&source, &target).await.is_err());
        assert_eq!(host.state.session_id, Some(source.id));
        assert_eq!(host.runner.config().session_id, source.id);
        assert_eq!(host.state.composer.text(), "unsent local draft");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert!(host.active_agent.is_none());
        assert!(Arc::ptr_eq(&runner, &host.runner.config().provider));
        assert_eq!(db.list_sessions().unwrap(), saved);
        assert_eq!(
            db.get_session_agent(target.id).unwrap().as_deref(),
            Some("coach")
        );
        let screen = rendered_screen(&host.state);
        assert!(screen.contains("Duplicate model or provider IDs"));
        for hidden in [
            "PRIVATE COACH INSTRUCTIONS",
            "PRIVATE_CONFLICT_ENV",
            PROVIDER,
            MODEL,
        ] {
            assert!(!screen.contains(hidden), "{hidden}");
        }
        // The bad override is unrelated to a different chat on the same base model.
        let ordinary = another(&host, selected);
        host.load_session(ordinary).await;
        assert_eq!(host.session_id, ordinary);
        assert_eq!(host.runner.config().model.id, selected);
    }
    assert!(left.turn_requests().is_empty() && right.turn_requests().is_empty());
    left.shutdown();
    right.shutdown();
}

#[tokio::test]
async fn saved_primary_override_is_rechecked_before_replacing_and_forking_history() {
    let left = MockAnthropic::start().await;
    let right = MockAnthropic::start().await;
    let f = TuiFixture::new(&left.base_url);
    add_provider(&f, &right, true);
    f.write_project_agent("coach", COACH);
    let mut host = test_host(&f).await;
    let owner = host.session_id;
    host.rename_session(owner, "Source".into());
    let db = host.runtime.repository.clone();
    let target = saved_coach(&host, "test-model");
    db.append_message(&Message::text(target.id, Role::User, "first prompt", 1))
        .unwrap();
    let before = db.list_sessions().unwrap();
    let path = f.paths.model_catalog.as_ref().unwrap();
    let original = std::fs::read_to_string(path).unwrap();
    host.state.composer.set_text("original draft");
    host.open_sessions();
    host_type(&mut host, "Source").await;
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert_eq!(host.delete_review.as_ref().unwrap().root().id, owner);
    std::fs::write(path, duplicate_coach_route(&original, &left, false)).unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, owner);
    assert_eq!(host.state.composer.text(), "original draft");
    assert_eq!(db.list_sessions().unwrap(), before);
    std::fs::write(path, &original).unwrap();
    host_key_plain(&mut host, KeyCode::F(5)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, target.id);
    assert_eq!(host.runner.config().model.id, MODEL);
    assert_eq!(host.active_agent.as_deref(), Some("coach"));
    assert!(db.get_session(owner).unwrap().is_none());

    let before = db.list_sessions().unwrap();
    host.state.composer.set_text("/fork 1");
    std::fs::write(path, duplicate_coach_route(&original, &left, true)).unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.session_id, target.id);
    assert_eq!(host.state.composer.text(), "/fork 1");
    assert_eq!(db.list_sessions().unwrap(), before);
    std::fs::write(path, &original).unwrap();
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_ne!(host.session_id, target.id);
    assert_eq!(host.runner.config().model.id, MODEL);
    assert_eq!(db.list_sessions().unwrap().len(), 2);
    assert_eq!(
        db.get_session_agent(host.session_id).unwrap().as_deref(),
        Some("coach")
    );
    assert!(left.turn_requests().is_empty() && right.turn_requests().is_empty());
    left.shutdown();
    right.shutdown();
}

#[tokio::test]
async fn saved_primary_override_does_not_clear_a_new_selection_during_stale_agent_repair() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_project_agent("coach", &COACH.replace(MODEL, "test-model"));
    let mut host = test_host(&f).await;
    let db = host.runtime.repository.clone();
    let id = another(&host, "test-cheap");
    db.set_session_agent(id, Some("removed-agent")).unwrap();
    let row = db.get_session(id).unwrap().unwrap();
    let prepared = host.prepare_session_model(&row).await.unwrap();
    db.set_session_agent(id, Some("coach")).unwrap();
    host.activate_prepared_session(row, &[], prepared).await;
    assert_eq!(db.get_session_agent(id).unwrap().as_deref(), Some("coach"));
    assert_ne!(host.active_agent.as_deref(), Some("coach"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn saved_primary_override_warns_on_missing_model_or_key_and_uses_a_valid_override() {
    let left = MockAnthropic::start().await;
    let right = MockAnthropic::start_scripted(vec![text_sse("coach response")]).await;
    for (available, key) in [(false, false), (true, false), (true, true)] {
        let f = TuiFixture::new(&left.base_url);
        if available {
            add_provider(&f, &right, key);
        }
        f.write_project_agent("coach", COACH);
        let mut host = test_host(&f).await;
        let target = saved_coach(&host, "test-cheap");
        host.load_session(target.id).await;
        assert_eq!(host.session_id, target.id);
        assert_eq!(host.active_agent.as_deref(), Some("coach"));
        assert_eq!(
            host.runner.config().model.id,
            if key { MODEL } else { "test-cheap" }
        );
        assert_eq!(
            host.runtime
                .repository
                .get_session(target.id)
                .unwrap()
                .unwrap(),
            target
        );
        let screen = rendered_screen(&host.state);
        assert_eq!(screen.contains("Agent model unavailable"), !key);
        assert!(!screen.contains("PRIVATE COACH INSTRUCTIONS"));
        if key {
            submit_draft(&mut host, "for the saved agent").await;
            assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        }
    }
    assert!(left.turn_requests().is_empty());
    let requests = right.turn_requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("for the saved agent"));
    left.shutdown();
    right.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_primary_tab_preserves_its_provider_policy_draft_and_broker() {
    let base = MockAnthropic::start_scripted(vec![
        tool_use_sse("base-wait", "question", &question_args_one()),
        text_sse("base done"),
    ])
    .await;
    let other = MockAnthropic::start_scripted(vec![
        tool_use_sse("coach-wait", "question", &question_args_one()),
        tool_use_sse(
            "coach-deny",
            "edit",
            &json!({"path":"untouched.txt","old_string":"one","new_string":"two"}),
        ),
        text_sse("coach done"),
    ])
    .await;
    let f = TuiFixture::new(&base.base_url);
    add_provider(&f, &other, true);
    f.write_workspace_file("untouched.txt", "one");
    f.write_project_agent("coach", COACH);
    f.write_global_config("[permissions]\nedit=\"allow\"\n");
    let mut host = test_host(&f).await;
    host.state.view.bell = crate::tui::display::Bell::Always;
    let first = host.session_id;
    let repo = host.runtime.repository.clone();
    let custom = repo
        .create_session_with_settings(
            &NewSession::new(&host.runtime.workspace_key, "test-model").with_title("Coach"),
            Some("coach"),
            None,
        )
        .unwrap();
    submit_draft(&mut host, "request for base only").await;
    host.execute_effect(Effect::LoadSession(custom.id)).await;
    assert_eq!(host.session_id, custom.id);
    assert_eq!(host.state.active_agent_label(), "coach");
    assert_eq!(host.state.displayed_model(), MODEL);
    assert_eq!(host.runtime.model.id, "test-model");
    assert_eq!(host.runner.config().model.id, MODEL);
    let policy = Arc::clone(&host.runner.config().permission_requester);
    assert!(!Arc::ptr_eq(&policy, &host.runtime.permission_requester));
    assert!(
        !host.tab_owner_matches(&custom),
        "Default-agent handoffs remain unavailable to a custom primary"
    );
    wait_for_tab(&mut host, first, true).await;
    submit_draft(&mut host, "request for coach only").await;
    host.state.composer.set_text("private coach draft");
    host.execute_effect(Effect::LoadSession(first)).await;
    assert_eq!(host.session_id, first);
    assert!(host.state.pending_question.is_some());
    assert_eq!(host.active_agent, None);
    wait_for_tab(&mut host, custom.id, true).await;
    assert_eq!(
        host.live_tabs[&custom.id]
            .state
            .pending_question
            .as_ref()
            .unwrap()
            .session_id,
        custom.id
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    host.drain_events();
    host_key(&mut host, KeyCode::Tab, KeyModifiers::CONTROL).await;
    assert_eq!(host.session_id, custom.id);
    assert_eq!(host.state.active_agent_label(), "coach");
    assert!(Arc::ptr_eq(
        &policy,
        &host.runner.config().permission_requester
    ));
    assert_eq!(host.state.composer.text(), "private coach draft");
    assert!(host.bell_turn(host.active_job.unwrap()));
    host_key_plain(&mut host, KeyCode::Esc).await;
    let outcome = next_turn(&mut host).await;
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    assert_eq!(outcome.steps, 3);
    assert!(host.state.pending_permission.is_none());
    assert_eq!(
        std::fs::read_to_string(f.workspace.join("untouched.txt")).unwrap(),
        "one"
    );
    let calls = other.turn_requests();
    assert_eq!(calls.len(), 3);
    assert!(
        calls[2].to_ascii_lowercase().contains("denied"),
        "Agent policy must block before writing"
    );
    for raw in &calls {
        let body = request_json(raw);
        assert_eq!(request_model(&body), MODEL);
        assert!(system_text(&body).contains("PRIVATE COACH INSTRUCTIONS"));
        assert_eq!(tool_names(&body), ["edit", "question", "read"]);
        assert!(raw.contains("request for coach only"));
        assert!(!raw.contains("private coach draft") && !raw.contains("request for base only"));
    }
    let calls = base.turn_requests();
    assert_eq!(calls.len(), 2);
    assert!(calls
        .iter()
        .all(|s| !s.contains("PRIVATE COACH") && !s.contains("coach only")));
    base.shutdown();
    other.shutdown();
}

#[tokio::test]
async fn switching_live_chats_never_falls_back_for_stale_custom_primaries() {
    let base = MockAnthropic::start_scripted(vec![
        tool_use_sse("base-wait", "question", &question_args_one()),
        text_sse("base done"),
    ])
    .await;
    let other = MockAnthropic::start().await;
    let f = TuiFixture::new(&base.base_url);
    add_provider(&f, &other, false);
    f.write_project_agent("coach", COACH);
    f.write_project_agent("worker", "---\nmode: subagent\n---\nworker");
    f.write_project_agent("available", "---\nmode: primary\n---\nreview");
    let mut host = test_host(&f).await;
    let left = host.session_id;
    let repo = host.runtime.repository.clone();
    let right = another(&host, "test-model");
    submit_draft(&mut host, "first request").await;
    host.state.composer.set_text("still here");
    for name in ["missing", "worker", "coach", "available"] {
        if name == "available" {
            f.write_project_agent(name, "---\nmode: primary\ntools: read\n---\nchanged policy");
        }
        repo.set_session_agent(right, Some(name)).unwrap();
        host.execute_effect(Effect::LoadSession(right)).await;
        assert_eq!(host.session_id, left, "{name}");
        assert_eq!(
            repo.get_session_agent(right).unwrap().as_deref(),
            Some(name)
        );
        assert!(host.live_tabs.is_empty() && host.active_job.is_some());
        assert_eq!(host.state.composer.text(), "still here");
    }
    assert!(other.turn_requests().is_empty());
    host.cancel_active_work();
    base.shutdown();
    other.shutdown();
}

async fn review_coach(host: &mut Host, text: &str) {
    super::super::session_control::request(host).await;
    super::super::excerpt::approval(host).await;
    let view = super::super::fork_picker::draw(host, 146, 54);
    for value in [
        "Primary agent: \"coach\"",
        "Base model: \"test-model\"",
        PROVIDER,
        MODEL,
        text,
    ] {
        assert!(view.contains(value), "{value} missing from {view}");
    }
    assert!(host
        .state
        .permission_view
        .is_some_and(|view| view.review_complete));
    assert!(!view.contains("PRIVATE COACH INSTRUCTIONS"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_handoffs_use_the_custom_recipient_for_first_queued_and_idle_turns() {
    use super::super::session_control::request;
    use tokio::sync::oneshot;
    let left = MockAnthropic::start().await;
    let (started, arrived) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    let right =
        MockAnthropic::start_with_gate(vec![text_sse("coach response")], Some((started, gate)))
            .await;
    let f = TuiFixture::new(&left.base_url);
    add_provider(&f, &right, true);
    f.write_project_agent("coach", COACH);
    f.write_global_config("terminal_session_control=true");
    let mut host = test_host(&f).await;
    let source = host.session_id;
    host.rename_session(source, "Control".into());
    left.queue(tool_use_sse(
        "make",
        "session_control",
        &json!({
            "action":"create","agent":"coach","title":"Assigned","prompt":"start assigned"
        }),
    ));
    submit_draft(&mut host, "ask for review").await;
    review_coach(&mut host, "start assigned").await;
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    request(&mut host).await;
    let id = *host.live_tabs.keys().next().unwrap();
    tokio::time::timeout(Duration::from_secs(8), arrived)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        host.runtime
            .repository
            .get_session_agent(id)
            .unwrap()
            .as_deref(),
        Some("coach")
    );
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    host.drain_events();
    let mut release = Some(release);
    for (queue, text) in [(true, "after first task"), (false, "ask idle coach")] {
        left.queue(tool_use_sse(
            "send",
            "session_control",
            &json!({
                "action":"prompt","session_id":id,"text":text,"queue":queue
            }),
        ));
        submit_draft(&mut host, "propose another task").await;
        review_coach(&mut host, text).await;
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        if queue {
            assert_eq!(right.turn_requests().len(), 1);
            release.take().unwrap().send(()).unwrap();
            wait_for_tab(&mut host, id, false).await;
        }
        request(&mut host).await;
        let peer = &host.live_tabs[&id];
        assert_eq!(peer.runner.config().model.id, MODEL);
        assert_eq!(peer.runtime.model.id, "test-model");
        assert_eq!(peer.state.active_agent_label(), "coach");
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        wait_for_tab(&mut host, id, false).await;
        host.drain_events();
        assert_eq!(host.session_id, source);
    }
    let calls = right.turn_requests();
    assert_eq!(calls.len(), 3);
    for (raw, text) in calls
        .iter()
        .zip(["start assigned", "after first task", "ask idle coach"])
    {
        let body = request_json(raw);
        assert_eq!(request_model(&body), MODEL);
        assert!(system_text(&body).contains("PRIVATE COACH INSTRUCTIONS"));
        assert_eq!(tool_names(&body), ["edit", "question", "read"]);
        assert!(raw.contains(text) && raw.contains(&source.to_string()));
    }
    assert!(left
        .turn_requests()
        .iter()
        .all(|raw| !raw.contains("PRIVATE COACH")
            && !raw.contains("start assigned")
            && !raw.contains("ask idle coach")
            && !raw.contains("after first task")));
    left.shutdown();
    right.shutdown();
}

#[tokio::test]
async fn edited_custom_policy_revokes_reviewed_creation_before_insertion() {
    let left = MockAnthropic::start().await;
    let right = MockAnthropic::start().await;
    let f = TuiFixture::new(&left.base_url);
    add_provider(&f, &right, true);
    f.write_project_agent("coach", COACH);
    f.write_global_config("terminal_session_control=true");
    let mut host = test_host(&f).await;
    let source = host.session_id;
    host.rename_session(source, "Control".into());
    left.queue(tool_use_sse(
        "make",
        "session_control",
        &json!({
            "action":"create","agent":"coach","prompt":"keep this confidential"
        }),
    ));
    submit_draft(&mut host, "propose a new chat").await;
    review_coach(&mut host, "keep this confidential").await;
    f.write_project_agent("coach", &COACH.replace("edit: deny", "edit: ask"));
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    super::super::session_control::request(&mut host).await;
    next_turn(&mut host).await;
    assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    assert_eq!(host.session_id, source);
    assert!(host.live_tabs.is_empty());
    assert!(right.turn_requests().is_empty());
    assert!(left
        .turn_requests()
        .iter()
        .all(|raw| !raw.contains("keep this confidential")));
    left.shutdown();
    right.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_recipient_steer_checks_profile_and_credentials_before_delivery() {
    use super::super::session_control::request;
    for revoke in ["no", "auth", "profile"] {
        let left = MockAnthropic::start().await;
        let right = MockAnthropic::start_scripted(vec![
            tool_use_sse("q", "question", &question_args_one()),
            text_sse("done"),
        ])
        .await;
        let f = TuiFixture::new(&left.base_url);
        add_provider(&f, &right, true);
        f.write_project_agent("coach", COACH);
        f.write_global_config("terminal_session_control=true");
        let mut host = test_host(&f).await;
        let target = host.session_id;
        host.rename_session(target, "Assigned".into());
        submit_draft(&mut host, "/agent coach").await;
        submit_draft(&mut host, "review here").await;
        host.state.composer.set_text("stay private");
        let source = new_tab(&mut host).await;
        host.rename_session(source, "Control".into());
        wait_for_tab(&mut host, target, true).await;
        let runner = host.live_tabs[&target].turn_runner.clone().unwrap();
        left.queue(tool_use_sse(
            "send",
            "session_control",
            &json!({
                "action":"prompt","session_id":target,"text":"steer the coach"
            }),
        ));
        submit_draft(&mut host, "ask the other chat").await;
        review_coach(&mut host, "steer the coach").await;
        match revoke {
            "auth" => {
                f.paths
                    .auth_store()
                    .save_api_key(PROVIDER, "other-auth-rotated")
                    .unwrap();
            }
            "profile" => f.write_project_agent("coach", &COACH.replace("edit: deny", "edit: ask")),
            _ => {}
        }
        host_key_plain(&mut host, KeyCode::Char('y')).await;
        request(&mut host).await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        assert_eq!(
            runner.pending_steers(),
            usize::from(revoke == "no"),
            "{revoke}"
        );
        assert!(left
            .turn_requests()
            .iter()
            .all(|raw| !raw.contains("stay private") && !raw.contains("steer the coach")));
        host.execute_effect(Effect::LoadSession(target)).await;
        assert_eq!(host.session_id, target);
        assert_eq!(host.state.composer.text(), "stay private");
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
        let calls = right.turn_requests();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].contains("steer the coach"), revoke == "no");
        assert!(!calls[1].contains("stay private"));
        left.shutdown();
        right.shutdown();
    }
}
