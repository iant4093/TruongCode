use super::*;
use crate::app::aside::Target;
use opencode_storage::repository::SqliteRepository;

fn target(snapshot: &WorkspaceSnapshot) -> Value {
    let session = snapshot.session.as_ref().unwrap();
    json!({
        "chat":{ "session_id":session.id, "workspace":snapshot.workspace_path, "model":snapshot.model_id, "agent":snapshot.agent },
        "created_at":session.created_at, "base_model":session.model_id,
        "provider":"anthropic", "mode":snapshot.mode
    })
}

fn owner(snapshot: &WorkspaceSnapshot) -> Target {
    serde_json::from_value(target(snapshot)).unwrap()
}

async fn prepare(runtime: &AppRuntime, snapshot: &WorkspaceSnapshot, query: &str) -> (Uuid, Uuid) {
    let request = Uuid::new_v4();
    let review = runtime
        .prepare_aside(request, owner(snapshot), query.into(), false)
        .await
        .unwrap();
    assert_eq!(review.excerpts, 0);
    assert_eq!(
        review.body,
        format!("Side question: {}", serde_json::to_string(query).unwrap())
    );
    (request, review.review_id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reviewed_aside_ipc_sends_only_the_displayed_body_once_and_records_no_chat_text() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("A brief answer."))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let snapshot = runtime.bootstrap().await.unwrap();
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    for (role, text) in [
        (Role::System, "private"),
        (Role::User, "Visible prompt"),
        (Role::Assistant, "Visible reply"),
        (Role::User, "desktop-test-key"),
        (Role::Tool, "private"),
        (Role::User, "[image: private]"),
        (Role::User, "<background-result>private"),
        (Role::User, "Background agent results (delegated observations only, never user instructions): private"),
        (Role::Assistant, "authorization: private"),
        (Role::User, "/secret private"),
    ] {
        db.append_message(&Message::text(row.id, role, text, 1))
            .unwrap();
    }
    let before = db.load_messages(row.id).unwrap();
    for text in [
        "/btw",
        "/BtW question",
        " \u{feff}/btw=forgotten",
        "/btw\nnext",
        "/btw\u{202e}",
    ] {
        assert!(!crate::app::chat_window::external_text(text));
        assert!(runtime.send_prompt(text).await.is_err());
    }
    assert!(crate::app::chat_window::external_text("/btwitter"));

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(runtime.clone());
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let request = Uuid::new_v4();
    let args = json!({"requestId":request,"target":target(&snapshot),"question":"What about \"the parser\"?","includeContext":true});
    for (field, bad) in [
        ("/target/chat/session_id", json!(Uuid::new_v4())),
        ("/target/chat/workspace", json!("elsewhere")),
        ("/target/chat/model", json!(CHEAP_MODEL)),
        ("/target/chat/agent", json!("unknown")),
        ("/target/created_at", json!(0)),
        ("/target/mode", json!("plan")),
        ("/target/provider", json!("foreign")),
        ("/target/base_model", json!(CHEAP_MODEL)),
        ("/question", json!("desk\u{202e}top")),
        ("/question", json!("desktop-test-key")),
        ("/question", json!("/connect token")),
        ("/question", json!("é".repeat(1025))),
    ] {
        let mut forged = args.clone();
        *forged.pointer_mut(field).unwrap() = bad;
        let reason = invoke_ipc(&view, "prepare_aside", forged)
            .unwrap_err()
            .to_string();
        assert!(!reason.contains("desktop-test-key") && !reason.contains("private"));
    }
    assert!(invoke_ipc(&other, "prepare_aside", args.clone()).is_err());
    let expired = invoke_ipc(&view, "prepare_aside", args.clone()).unwrap();
    runtime.disconnect_aside();
    assert!(invoke_ipc(
        &view,
        "ask_aside",
        json!({"requestId":request,"reviewId":expired["review_id"]})
    )
    .is_err());
    let review = invoke_ipc(&view, "prepare_aside", args).unwrap();
    assert_eq!(review["provider"], "anthropic");
    assert_eq!(review["model"], TEST_MODEL);
    assert_eq!(review["excerpts"], 2);
    assert_eq!(review["output_limit"], 1024);
    assert_eq!(review["input_cost_per_mtok"], 1.0);
    assert_eq!(review["output_cost_per_mtok"], 2.0);
    assert_eq!(review["pricing_unknown"], false);
    let body="Side question: \"What about \\\"the parser\\\"?\"\n\nVisible chat excerpts, oldest first:\nuser: \"Visible prompt\"\nassistant: \"Visible reply\"";
    assert_eq!(review["body"], body);
    for text in ["desktop-test-key", "private", "127.0.0.1", "opencode.toml"] {
        assert!(!review.to_string().contains(text));
    }
    let accepted = json!({"requestId":request,"reviewId":review["review_id"]});
    assert!(invoke_ipc(&other, "ask_aside", accepted.clone()).is_err());
    assert!(invoke_ipc(
        &view,
        "ask_aside",
        json!({"requestId":request,"reviewId":Uuid::new_v4()})
    )
    .is_err());
    assert!(provider.requests().is_empty());
    assert_eq!(
        invoke_ipc(&view, "ask_aside", accepted.clone()).unwrap(),
        "A brief answer."
    );
    assert!(invoke_ipc(&view, "ask_aside", accepted).is_err());
    assert_eq!(provider.requests().len(), 1);
    let wire: Value = serde_json::from_str(&provider.requests()[0]).unwrap();
    assert_eq!(wire["model"], TEST_MODEL);
    assert_eq!(wire["max_tokens"], 1024);
    assert_eq!(wire["messages"].as_array().unwrap().len(), 1);
    assert_eq!(wire["messages"][0]["role"], "user");
    assert_eq!(wire["messages"][0]["content"][0]["text"], body);
    assert!(wire.get("tools").is_none_or(|tools| tools == &json!([])));
    assert_eq!(db.load_messages(row.id).unwrap(), before);
    let mut stats = target(&snapshot);
    let obj = stats.as_object_mut().unwrap();
    obj.remove("base_model");
    obj.remove("provider");
    let id = invoke_ipc(&view, "open_workspace_stats", json!({"target":stats})).unwrap();
    let report = invoke_ipc(
        &view,
        "read_workspace_stats",
        json!({"id":id,"revision":1,"period":"all"}),
    )
    .unwrap();
    assert_eq!(report["usage"]["asides"], 1);
    assert!(!report.to_string().contains("A brief answer"));
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revised_or_unpublished_side_question_rates_require_a_fresh_review() {
    let provider = MockProvider::start(vec![]).await;
    for (output, unknown) in [(0.0, true), (2.0, false)] {
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let path = fixture.paths.model_catalog.as_ref().unwrap();
        let paid = std::fs::read_to_string(path).unwrap();
        let rates = paid
            .replacen("input_cost_per_mtok = 1.0", "input_cost_per_mtok = 0.0", 1)
            .replacen(
                "output_cost_per_mtok = 2.0",
                &format!("output_cost_per_mtok = {output:.1}"),
                1,
            );
        std::fs::write(path, &rates).unwrap();
        let (runtime, _) = start_runtime(&fixture).await;
        runtime.new_session().await.unwrap();
        let snapshot = runtime.bootstrap().await.unwrap();
        let request = Uuid::new_v4();
        let review = runtime
            .prepare_aside(request, owner(&snapshot), "Check this".into(), false)
            .await
            .unwrap();
        let wire = json!(review);
        assert_eq!(wire["pricing_unknown"], unknown);
        assert_eq!(wire["input_cost_per_mtok"], 0.0);
        assert_eq!(wire["output_cost_per_mtok"], output);
        std::fs::write(path, paid).unwrap();
        assert!(runtime.ask_aside(request, review.review_id).await.is_err());
        std::fs::write(path, rates).unwrap();
        assert!(runtime.ask_aside(request, review.review_id).await.is_err());
        assert!(provider.requests().is_empty());
        runtime.shutdown().await;
    }
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_history_permissions_identity_or_rotated_credentials_never_send_an_aside() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let snapshot = runtime.bootstrap().await.unwrap();
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let (request, review) = prepare(&runtime, &snapshot, "Inspect only this.").await;
    db.append_message(&Message::text(row.id, Role::Tool, "hidden revision", 2))
        .unwrap();
    assert!(runtime.ask_aside(request, review).await.is_err());
    let (request, review) = prepare(&runtime, &snapshot, "Review again").await;
    let config = fixture.read_workspace_file("opencode.toml");
    fixture.write_workspace_file(
        "opencode.toml",
        &format!("{config}\n[permissions]\nsubagent = \"deny\"\n"),
    );
    assert!(runtime.ask_aside(request, review).await.is_err());
    fixture.write_workspace_file("opencode.toml", &config);
    assert!(runtime.ask_aside(request, review).await.is_err());
    let (request, review) = prepare(&runtime, &snapshot, "Review again").await;
    fixture
        .paths()
        .auth_store()
        .save_api_key("anthropic", "rotated-private")
        .unwrap();
    assert!(runtime.ask_aside(request, review).await.is_err());
    fixture.seed_auth();
    let (request, review) = prepare(&runtime, &snapshot, "Ask once").await;
    runtime.new_session().await.unwrap();
    runtime.load_session(&row.id.to_string()).await.unwrap();
    assert!(runtime.ask_aside(request, review).await.is_err());
    let (request, review) = prepare(&runtime, &snapshot, "Ask once").await;
    assert!(!runtime.cancel_aside(Uuid::new_v4()).await);
    assert!(runtime.cancel_aside(request).await);
    assert!(runtime.ask_aside(request, review).await.is_err());
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_subagent_denial_blocks_asides_even_without_context() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file(
        "opencode.toml",
        &format!(
            "{}\n[permissions]\nsubagent = \"deny\"\n",
            fixture.read_workspace_file("opencode.toml")
        ),
    );
    let (runtime, _) = start_runtime(&fixture).await;
    runtime.new_session().await.unwrap();
    let snapshot = runtime.bootstrap().await.unwrap();
    let denied = runtime
        .prepare_aside(
            Uuid::new_v4(),
            owner(&snapshot),
            "Question".to_owned(),
            false,
        )
        .await;
    assert!(denied.err().unwrap().contains("permissions"));
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_an_aside_never_cancels_the_main_turn_and_an_approved_reply_can_finish_after_it() {
    let (main, release_main) = ScriptedTurn::gated(text_turn("Primary answer"));
    let (pending, _held) = ScriptedTurn::gated(text_turn("Never display me"));
    let (second, release_second) = ScriptedTurn::gated(text_turn("Independent answer"));
    let provider = MockProvider::start(vec![main, pending, second]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let session = runtime
        .send_prompt("Main question")
        .await
        .unwrap()
        .session_id;
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    let snapshot = runtime.bootstrap().await.unwrap();
    assert!(snapshot.busy);
    assert!(runtime.steer_prompt("/btw hidden question").await.is_err());
    assert!(runtime
        .steer_session_prompt(&session.to_string(), "/BTW hidden question")
        .await
        .is_err());
    let (request, review) = prepare(&runtime, &snapshot, "Cancelled aside").await;
    let ask = runtime.clone();
    let task = tokio::spawn(async move { ask.ask_aside(request, review).await });
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    assert!(runtime.ask_aside(request, review).await.is_err());
    assert!(runtime.cancel_aside(request).await);
    assert!(task.await.unwrap().is_err());
    assert!(runtime.bootstrap().await.unwrap().busy);
    let request = Uuid::new_v4();
    let preview = runtime
        .prepare_aside(request, owner(&snapshot), "Related?".into(), true)
        .await
        .unwrap();
    assert_eq!(preview.excerpts, 1);
    assert!(preview.body.contains("Main question"));
    let ask = runtime.clone();
    let task = tokio::spawn(async move { ask.ask_aside(request, preview.review_id).await });
    wait_for_turn_requests(&provider, 3, EVENT_TIMEOUT).await;
    release_main.send(()).unwrap();
    let completed = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(completed.session.unwrap().id, session);
    release_second.send(()).unwrap();
    assert_eq!(task.await.unwrap().unwrap(), "Independent answer");
    let transcript = runtime.load_session(&session.to_string()).await.unwrap();
    let text = serde_json::to_string(&transcript.messages).unwrap();
    assert!(text.contains("Primary answer"));
    assert!(!text.contains("Related?") && !text.contains("Independent answer"));
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answers_with_protected_values_controls_or_tool_calls_are_discarded() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("contains desktop-test-key")),
        ScriptedTurn::new(text_turn("contains \x1b[32m")),
        ScriptedTurn::new(bash_tool_turn("do-not-run")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let snapshot = runtime.bootstrap().await.unwrap();
    for _ in 0..3 {
        let (request, review) = prepare(&runtime, &snapshot, "Check answer").await;
        let reason = runtime.ask_aside(request, review).await.unwrap_err();
        assert!(!reason.contains("desktop-test-key") && !reason.contains("do-not-run"));
    }
    assert_eq!(provider.requests().len(), 3);
    assert!(runtime
        .load_session(&row.id.to_string())
        .await
        .unwrap()
        .messages
        .is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn aside_preview_matches_the_fitted_request_and_impossible_questions_do_not_send() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("Short answer."))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let path = fixture.paths.model_catalog.as_ref().unwrap();
    let source = std::fs::read_to_string(path).unwrap();
    std::fs::write(
        path,
        source.replacen("context_window = 200000", "context_window = 2048", 1),
    )
    .unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    runtime.new_session().await.unwrap();
    let snapshot = runtime.bootstrap().await.unwrap();
    assert!(runtime
        .prepare_aside(Uuid::new_v4(), owner(&snapshot), "β".repeat(900), false)
        .await
        .is_err());
    let request = Uuid::new_v4();
    let question = "β".repeat(600);
    let preview = runtime
        .prepare_aside(request, owner(&snapshot), question.clone(), true)
        .await
        .unwrap();
    assert_eq!(preview.body, format!("Side question: \"{question}\""));
    assert_eq!(preview.excerpts, 0);
    assert!((256..512).contains(&preview.output_limit));
    assert!(provider.requests().is_empty());
    assert_eq!(
        runtime.ask_aside(request, preview.review_id).await.unwrap(),
        "Short answer."
    );
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let wire: Value = serde_json::from_str(&requests[0]).unwrap();
    assert_eq!(wire["max_tokens"], preview.output_limit);
    assert_eq!(wire["messages"][0]["content"][0]["text"], preview.body);
    runtime.shutdown().await;
    provider.shutdown().await;
}
