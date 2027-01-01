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
        "/SIDE",
        "\u{200b}/SiDe=hidden",
        "/side\nask",
        "/side\u{202e}hidden",
        " \u{feff}/btw=forgotten",
        "/btw\nnext",
        "/btw\u{202e}",
    ] {
        assert!(!crate::app::chat_window::external_text(text));
        assert!(runtime.send_prompt(text).await.is_err());
    }
    assert!(crate::app::chat_window::external_text("/btwitter"));
    assert!(crate::app::chat_window::external_text("/sidecar"));
    assert!(crate::app::chat_window::external_text("/side-help now"));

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
async fn aside_follow_up_requires_the_last_successful_body_and_one_new_approval() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("First private answer.")),
        ScriptedTurn::new(text_turn("Second private answer.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let snapshot = runtime.bootstrap().await.unwrap();
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    db.append_message(&Message::text(row.id, Role::User, "Main context", 1))
        .unwrap();
    let before = db.load_messages(row.id).unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(runtime.clone());
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let request = Uuid::new_v4();
    let args = json!({"requestId":request,"target":target(&snapshot),"question":"First?","includeContext":true,"thread":{"kind":"new"}});
    let mut forged = args.clone();
    forged["thread"]["answers"] = json!(["Private injected answer"]);
    assert!(invoke_ipc(&view, "prepare_aside", forged).is_err());
    let first = invoke_ipc(&view, "prepare_aside", args).unwrap();
    assert_eq!(first["exchanges"], 0);
    assert_eq!(first["excerpts"], 1);
    let accepted = json!({"requestId":request,"reviewId":first["review_id"]});
    let next = Uuid::new_v4();
    let follow = json!({"requestId":next,"target":target(&snapshot),"question":"What next?","includeContext":false,
        "thread":{"kind":"follow","request_id":request,"review_id":first["review_id"]}});
    // A still-pending review is never enough to mint history or replace it.
    assert!(invoke_ipc(&view, "prepare_aside", follow.clone()).is_err());
    assert!(provider.requests().is_empty());
    assert_eq!(
        invoke_ipc(&view, "ask_aside", accepted.clone()).unwrap(),
        "First private answer."
    );
    assert!(invoke_ipc(&view, "ask_aside", accepted).is_err());
    for (field, value) in [
        ("/requestId", json!(request)),
        ("/thread/request_id", json!(Uuid::new_v4())),
        ("/thread/review_id", json!(Uuid::new_v4())),
        ("/target/chat/session_id", json!(Uuid::new_v4())),
        ("/target/created_at", json!(0)),
    ] {
        let mut bad = follow.clone();
        *bad.pointer_mut(field).unwrap() = value;
        let err = invoke_ipc(&view, "prepare_aside", bad).unwrap_err();
        assert!(!err.to_string().contains("First private answer"));
    }
    let review = invoke_ipc(&view, "prepare_aside", follow.clone()).unwrap();
    let body="Side question: \"What next?\"\n\nPrevious side exchanges, oldest first:\nuser: \"First?\"\nassistant: \"First private answer.\"";
    assert_eq!(review["body"], body);
    assert_eq!(review["excerpts"], 0);
    assert_eq!(review["exchanges"], 1);
    assert_eq!(provider.requests().len(), 1);
    assert!(invoke_ipc(
        &view,
        "ask_aside",
        json!({"requestId":next,"reviewId":first["review_id"]})
    )
    .is_err());
    assert_eq!(
        invoke_ipc(
            &view,
            "ask_aside",
            json!({"requestId":next,"reviewId":review["review_id"]})
        )
        .unwrap(),
        "Second private answer."
    );
    assert_eq!(provider.requests().len(), 2);
    let wire: Value = serde_json::from_str(&provider.requests()[1]).unwrap();
    assert_eq!(wire["messages"][0]["content"][0]["text"], body);
    assert!(wire.get("tools").is_none_or(|t| t == &json!([])));
    assert_eq!(db.load_messages(row.id).unwrap(), before);
    assert!(!runtime.cancel_aside(request).await);
    let mut stale = follow.clone();
    stale["requestId"] = json!(Uuid::new_v4());
    assert!(invoke_ipc(&view, "prepare_aside", stale).is_err());
    let third = Uuid::new_v4();
    let mut again = follow;
    again["requestId"] = json!(third);
    again["thread"]["request_id"] = json!(next);
    again["thread"]["review_id"] = review["review_id"].clone();
    let pending = invoke_ipc(&view, "prepare_aside", again.clone()).unwrap();
    assert_eq!(pending["exchanges"], 2);
    assert!(runtime.cancel_aside(next).await);
    assert!(invoke_ipc(
        &view,
        "ask_aside",
        json!({"requestId":third,"reviewId":pending["review_id"]})
    )
    .is_err());
    assert!(invoke_ipc(&view, "prepare_aside", again).is_err());
    assert_eq!(provider.requests().len(), 2);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aside_follow_ups_reject_document_switches_history_changes_and_new_credentials() {
    use crate::app::aside::ThreadRequest;
    for case in [
        "document",
        "history",
        "credentials",
        "session",
        "legacy",
        "denied",
    ] {
        let provider =
            MockProvider::start(vec![ScriptedTurn::new(text_turn("Answer for this owner."))]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let (runtime, _) = start_runtime(&fixture).await;
        let row = runtime.new_session().await.unwrap().session;
        let snapshot = runtime.bootstrap().await.unwrap();
        let id = Uuid::new_v4();
        let review = runtime
            .prepare_thread_question(
                id,
                owner(&snapshot),
                "Why?".into(),
                false,
                (case != "legacy").then_some(ThreadRequest::New {}),
            )
            .await
            .unwrap();
        runtime.ask_aside(id, review.review_id).await.unwrap();
        match case {
            "document" => runtime.disconnect_aside(),
            "history" => {
                SqliteRepository::open(import_file_path(&fixture))
                    .unwrap()
                    .append_message(&Message::text(row.id, Role::Tool, "hidden change", 2))
                    .unwrap();
            }
            "credentials" => {
                fixture
                    .paths()
                    .auth_store()
                    .save_api_key("anthropic", "rotated-private")
                    .unwrap();
            }
            "session" => {
                runtime.new_session().await.unwrap();
                runtime.load_session(&row.id.to_string()).await.unwrap();
            }
            "denied" => {
                let config = fixture.read_workspace_file("opencode.toml");
                fixture.write_workspace_file(
                    "opencode.toml",
                    &format!("{config}\n[permissions]\nsubagent = \"deny\"\n"),
                );
            }
            _ => {}
        }
        let result = runtime
            .prepare_thread_question(
                Uuid::new_v4(),
                owner(&snapshot),
                "Next?".into(),
                false,
                Some(ThreadRequest::Follow {
                    request_id: id,
                    review_id: review.review_id,
                }),
            )
            .await;
        let err = result
            .err()
            .unwrap_or_else(|| panic!("reused stale conversation for {case}"));
        assert!(!err.contains("Answer for this owner.") && !err.contains("rotated-private"));
        assert_eq!(provider.requests().len(), 1);
        runtime.shutdown().await;
        provider.shutdown().await;
    }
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
    assert!(runtime.steer_prompt("/side hidden question").await.is_err());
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

#[tokio::test]
async fn expired_side_history_releases_a_prepared_follow_up_without_sending() {
    use crate::app::aside::ThreadRequest;
    let provider =
        MockProvider::start(vec![ScriptedTurn::new(text_turn("One private answer"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    runtime.new_session().await.unwrap();
    let snapshot = runtime.bootstrap().await.unwrap();
    let id = Uuid::new_v4();
    let preview = runtime
        .prepare_thread_question(
            id,
            owner(&snapshot),
            "First?".into(),
            false,
            Some(ThreadRequest::New {}),
        )
        .await
        .unwrap();
    assert_eq!(
        runtime.ask_aside(id, preview.review_id).await.unwrap(),
        "One private answer"
    );
    let previous = Some(ThreadRequest::Follow {
        request_id: id,
        review_id: preview.review_id,
    });
    let follow = Uuid::new_v4();
    let pending = runtime
        .prepare_thread_question(follow, owner(&snapshot), "Second?".into(), false, previous)
        .await
        .unwrap();
    assert_eq!(pending.exchanges, 1);
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(901)).await;
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    tokio::time::resume();
    assert!(!runtime.cancel_aside(id).await);
    assert!(!runtime.cancel_aside(follow).await);
    assert!(runtime.ask_aside(follow, pending.review_id).await.is_err());
    assert!(runtime
        .prepare_thread_question(
            Uuid::new_v4(),
            owner(&snapshot),
            "Late?".into(),
            false,
            previous
        )
        .await
        .is_err());
    assert_eq!(provider.requests().len(), 1);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn side_history_survives_its_own_main_turn_finishing_without_inheriting_its_excerpts() {
    use crate::app::aside::ThreadRequest;
    for finish_first in [true, false] {
        let (main, release_main) = ScriptedTurn::gated(text_turn("Primary answer"));
        let (aside, release_aside) = ScriptedTurn::gated(text_turn("Independent answer"));
        let provider = MockProvider::start(vec![
            main,
            aside,
            ScriptedTurn::new(text_turn("Another answer")),
        ])
        .await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let (runtime, _) = start_runtime(&fixture).await;
        let session = runtime
            .send_prompt("Main question")
            .await
            .unwrap()
            .session_id;
        wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
        let snapshot = runtime.bootstrap().await.unwrap();
        let id = Uuid::new_v4();
        let preview = runtime
            .prepare_thread_question(
                id,
                owner(&snapshot),
                "Related?".into(),
                true,
                Some(ThreadRequest::New {}),
            )
            .await
            .unwrap();
        assert_eq!(preview.excerpts, 1);
        let ask = runtime.clone();
        let task = tokio::spawn(async move { ask.ask_aside(id, preview.review_id).await });
        wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
        let complete = async {
            release_main.send(()).unwrap();
            let completed = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
            assert_eq!(completed.session.unwrap().id, session);
        };
        let reply = async {
            release_aside.send(()).unwrap();
            assert_eq!(task.await.unwrap().unwrap(), "Independent answer");
        };
        if finish_first {
            complete.await;
            reply.await;
        } else {
            reply.await;
            complete.await;
        }
        let next = Uuid::new_v4();
        let follow = runtime
            .prepare_thread_question(
                next,
                owner(&snapshot),
                "Details?".into(),
                false,
                Some(ThreadRequest::Follow {
                    request_id: id,
                    review_id: preview.review_id,
                }),
            )
            .await
            .unwrap();
        assert_eq!((follow.exchanges, follow.excerpts), (1, 0));
        assert!(follow.body.contains("Independent answer") && follow.body.contains("Related?"));
        assert!(!follow.body.contains("Main question") && !follow.body.contains("Primary answer"));
        assert_eq!(
            runtime.ask_aside(next, follow.review_id).await.unwrap(),
            "Another answer"
        );
        assert!(runtime.cancel_aside(next).await);
        let turns = non_title_requests(&provider);
        assert_eq!(turns.len(), 3);
        let wire: Value = serde_json::from_str(&turns[2]).unwrap();
        assert_eq!(wire["messages"][0]["content"][0]["text"], follow.body);
        let titles = title_requests(&provider);
        assert!(titles.len() <= 1);
        for title in titles {
            assert!(
                !title.contains("Independent answer")
                    && !title.contains("Related?")
                    && !title.contains("Details?")
            );
        }
        runtime.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_aside_ipc_only_keeps_the_native_pairs_and_reopens_without_a_charge() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("Inspect @lib.rs.")),
        ScriptedTurn::new(text_turn("Try the second branch.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let snapshot = runtime.bootstrap().await.unwrap();
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    db.append_message(&Message::text(row.id, Role::User, "Main chat only", 1))
        .unwrap();
    let main = db.load_messages(row.id).unwrap();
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
    let target = target(&snapshot);
    let list = || invoke_ipc(&view, "list_aside_threads", json!({"target":target})).unwrap();
    let request = Uuid::new_v4();
    let preview=invoke_ipc(&view,"prepare_aside",json!({
        "requestId":request,"target":target,"question":"Where?","includeContext":true,"thread":{"kind":"new"}
    })).unwrap();
    assert_eq!(preview["excerpts"], 1);
    assert!(preview["body"].as_str().unwrap().contains("Main chat only"));
    let source = json!({"kind":"follow","request_id":request,"review_id":preview["review_id"]});
    let save = json!({"target":target,"source":source,"previous":null});
    assert!(invoke_ipc(&view, "save_aside_thread", save.clone()).is_err());
    assert!(invoke_ipc(&view, "list_aside_threads", json!({"target":target})).is_err());
    assert_eq!(
        invoke_ipc(
            &view,
            "ask_aside",
            json!({"requestId":request,"reviewId":preview["review_id"]})
        )
        .unwrap(),
        "Inspect @lib.rs."
    );
    assert_eq!(list(), json!([]));
    assert!(invoke_ipc(&other, "save_aside_thread", save.clone()).is_err());
    let mut forged = save.clone();
    forged["source"]["answer"] = json!("Extra answer");
    assert!(invoke_ipc(&view, "save_aside_thread", forged).is_err());
    assert_eq!(list(), json!([]));
    let draft = invoke_ipc(
        &view,
        "aside_handoff",
        json!({"target":target,"source":source}),
    )
    .unwrap();
    let draft = draft.as_str().unwrap();
    assert!(draft.contains("Where?"));
    assert!(draft.contains("Inspect \\u0040lib.rs."));
    assert!(!draft.contains("Main chat only"));
    assert_eq!(list(), json!([]));
    let key = invoke_ipc(&view, "save_aside_thread", save.clone()).unwrap();
    assert!(invoke_ipc(&view, "save_aside_thread", save).is_err());
    assert!(runtime.cancel_aside(request).await);
    assert!(invoke_ipc(
        &view,
        "aside_handoff",
        json!({"target":target,"source":source})
    )
    .is_err());
    assert!(invoke_ipc(&other, "list_aside_threads", json!({"target":target})).is_err());
    let rows = list();
    assert_eq!(rows[0]["key"], key);
    assert_eq!(rows[0]["count"], 1);
    assert_eq!(rows[0]["first_question"], "Where?");
    assert!(!rows.to_string().contains("Inspect"));
    let opened = Uuid::new_v4();
    let open = json!({"target":target,"requestId":opened,"key":key});
    assert!(invoke_ipc(&other, "open_aside_thread", open.clone()).is_err());
    let copy = invoke_ipc(&view, "open_aside_thread", open.clone()).unwrap();
    assert_eq!(copy["session_id"], row.id.to_string());
    assert_eq!(copy["key"], key);
    assert_ne!(copy["review_id"], preview["review_id"]);
    assert_eq!(
        copy["exchanges"],
        json!([{"question":"Where?","answer":"Inspect @lib.rs."}])
    );
    assert!(!copy.to_string().contains("Main chat only"));
    assert_eq!(provider.requests().len(), 1);
    let restored = json!({"kind":"follow","request_id":opened,"review_id":copy["review_id"]});
    let next = Uuid::new_v4();
    let follow=invoke_ipc(&view,"prepare_aside",json!({
        "requestId":next,"target":target,"question":"Which branch?","includeContext":false,"thread":restored
    })).unwrap();
    assert_eq!(follow["exchanges"], 1);
    assert_eq!(follow["excerpts"], 0);
    assert!(follow["body"]
        .as_str()
        .unwrap()
        .contains("Inspect @lib.rs."));
    assert_eq!(provider.requests().len(), 1);
    assert_eq!(
        invoke_ipc(
            &view,
            "ask_aside",
            json!({"requestId":next,"reviewId":follow["review_id"]})
        )
        .unwrap(),
        "Try the second branch."
    );
    assert_eq!(list()[0]["count"], 1);
    let last = json!({"kind":"follow","request_id":next,"review_id":follow["review_id"]});
    let mut replace = json!({"target":target,"source":last,"previous":null});
    assert!(invoke_ipc(&view, "save_aside_thread", replace.clone()).is_err());
    replace["previous"] = key.clone();
    let updated = invoke_ipc(&view, "save_aside_thread", replace).unwrap();
    assert_eq!(updated["id"], key["id"]);
    assert_ne!(updated["revision"], key["revision"]);
    assert_eq!(list()[0]["count"], 2);
    assert!(runtime.cancel_aside(next).await);
    assert!(invoke_ipc(&view, "open_aside_thread", open).is_err());
    assert!(invoke_ipc(
        &view,
        "delete_aside_thread",
        json!({"target":target,"key":key})
    )
    .is_err());
    let delete = json!({"target":target,"key":updated});
    assert!(invoke_ipc(&other, "delete_aside_thread", delete.clone()).is_err());
    invoke_ipc(&view, "delete_aside_thread", delete).unwrap();
    assert_eq!(list(), json!([]));
    assert_eq!(provider.requests().len(), 2);
    assert_eq!(db.load_messages(row.id).unwrap(), main);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removed_saved_question_revokes_its_follow_up_even_after_paid_review() {
    use crate::app::aside::ThreadRequest;
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let id = runtime.new_session().await.unwrap().session.id;
    let snapshot = runtime.bootstrap().await.unwrap();
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let row = db.get_session(id).unwrap().unwrap();
    let key = db
        .save_side_thread(&row, None, &[("Original", "Text")])
        .unwrap();
    let req = Uuid::new_v4();
    let restored = runtime
        .open_aside_thread(req, owner(&snapshot), key.into())
        .await
        .unwrap();
    let nonce = serde_json::to_value(restored).unwrap()["review_id"].clone();
    let follow = ThreadRequest::Follow {
        request_id: req,
        review_id: serde_json::from_value(nonce).unwrap(),
    };
    let request = Uuid::new_v4();
    let preview = runtime
        .prepare_thread_question(
            request,
            owner(&snapshot),
            "Any news?".to_string(),
            false,
            Some(follow),
        )
        .await
        .unwrap();
    assert_eq!(preview.exchanges, 1);
    db.delete_side_thread(&row, key).unwrap();
    assert!(runtime.ask_aside(request, preview.review_id).await.is_err());
    assert!(runtime
        .aside_handoff(owner(&snapshot), follow)
        .await
        .is_err());
    assert!(provider.requests().is_empty());
    assert!(db.load_messages(id).unwrap().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_questions_reject_foreign_owner_archives_and_private_labels_but_allow_removal() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let id = runtime.new_session().await.unwrap().session.id;
    let snapshot = runtime.bootstrap().await.unwrap();
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let row = db.get_session(id).unwrap().unwrap();
    let key = db
        .save_side_thread(&row, None, &[("desktop-test-key", "Private answer")])
        .unwrap();
    let rows = runtime.list_aside_threads(owner(&snapshot)).await.unwrap();
    let output = serde_json::to_value(rows).unwrap();
    assert_eq!(output[0]["first_question"], Value::Null);
    assert!(!output.to_string().contains("desktop-test-key"));
    assert!(runtime
        .open_aside_thread(Uuid::new_v4(), owner(&snapshot), key.into())
        .await
        .is_err());
    let mut foreign = owner(&snapshot);
    foreign.created_at += 1;
    assert!(runtime.list_aside_threads(foreign.clone()).await.is_err());
    assert!(runtime
        .delete_aside_thread(foreign, key.into())
        .await
        .is_err());
    db.set_session_archived(id, true).unwrap();
    assert!(runtime
        .delete_aside_thread(owner(&snapshot), key.into())
        .await
        .is_err());
    db.set_session_archived(id, false).unwrap();
    runtime
        .delete_aside_thread(owner(&snapshot), key.into())
        .await
        .unwrap();
    assert!(db.side_threads(&row).unwrap().is_empty());
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

mod lookups;

mod selection;
