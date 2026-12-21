use super::*;
use opencode_storage::repository::SqliteRepository;

const OBJECTIVE: &str = "Finish the build 🧰\nVerify tests.";

fn target(snapshot: &WorkspaceSnapshot) -> Value {
    let session = snapshot.session.as_ref().unwrap();
    json!({
        "chat":{ "session_id":session.id, "workspace":snapshot.workspace_path, "model":snapshot.model_id, "agent":snapshot.agent },
        "created_at":session.created_at, "base_model":session.model_id,
        "provider":"anthropic", "mode":snapshot.mode
    })
}

fn start(snapshot: &WorkspaceSnapshot) -> Value {
    json!({"request":{
        "request_id":Uuid::new_v4(),"target":target(snapshot),"expected_revision":null,
        "context":{"access":"ask","fast":false,"attachment_count":0},
        "action":{"kind":"set","objective":OBJECTIVE},
    }})
}

fn approve(request: &Value, preview: &Value) -> Value {
    let body = &request["request"];
    json!({"approval":{
        "request_id":body["request_id"],"target":body["target"],
        "review_id":preview["review_id"],"context":body["context"],
    }})
}

fn read(view: &WebviewWindow<MockRuntime>, snapshot: &WorkspaceSnapshot) -> Value {
    invoke_ipc(view, "read_goal", json!({"target":target(snapshot)})).unwrap()
}

fn done() -> ScriptedTurn {
    ScriptedTurn::new(text_turn(r#"{"verdict":"done","reason":"All tests pass"}"#))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_reviewed_foreground_goal_runs_and_clear_needs_a_separate_current_review() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("Built and tested.")),
        done(),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let snapshot = runtime.bootstrap().await.unwrap();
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
    let request = start(&snapshot);
    let empty = read(&view, &snapshot);
    assert!(empty["goal"].is_null() && empty["active_turn"].is_null());
    assert_eq!(empty["created_at"], row.created_at);
    assert_eq!(empty["workspace"], snapshot.workspace_path);
    assert!(invoke_ipc(&other, "read_goal", json!({"target":target(&snapshot)})).is_err());
    assert!(invoke_ipc(&other, "prepare_goal", request.clone()).is_err());
    let review = invoke_ipc(&view, "prepare_goal", request.clone()).unwrap();
    assert_eq!(review["session_id"], row.id.to_string());
    assert_eq!(review["objective"], OBJECTIVE);
    assert_eq!(review["action"], "start");
    assert_eq!(review["model"], TEST_MODEL);
    assert_eq!(review["provider"], "anthropic");
    assert_eq!(review["input_cost_per_mtok"], 1.0);
    assert_eq!(review["output_cost_per_mtok"], 2.0);
    assert!((1..=50).contains(&review["max_checks"].as_u64().unwrap()));
    let approval = approve(&request, &review);
    assert!(invoke_ipc(&other, "approve_goal", approval.clone()).is_err());
    let mut wrong = approval.clone();
    wrong["approval"]["review_id"] = json!(Uuid::new_v4());
    assert!(invoke_ipc(&view, "approve_goal", wrong).is_err());
    assert!(provider.requests().is_empty());
    assert_eq!(read(&view, &snapshot), empty);
    let receipt = invoke_ipc(&view, "approve_goal", approval.clone()).unwrap();
    assert_eq!(receipt, json!({"session_id":row.id,"cleared":false}));
    assert!(invoke_ipc(&view, "approve_goal", approval).is_err());
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let messages = db.load_messages(row.id).unwrap();
    assert!(messages.iter().any(|msg| msg.role == Role::User
        && matches!(msg.parts.as_slice(),[MessagePart::Text{text}] if text==OBJECTIVE)));
    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let saved = read(&view, &snapshot);
    assert!(saved["active_turn"].is_null());
    let progress = &saved["goal"];
    assert_eq!(progress["complete"], true);
    assert_eq!(progress["rounds"], 1);
    assert_eq!(
        progress["reason"],
        "The model judged the goal complete. Review the evidence in the answer."
    );
    assert!(!saved.to_string().contains("All tests pass"));
    assert_eq!(progress["objective"], OBJECTIVE);
    let wire = non_title_requests(&provider);
    assert_eq!(wire.len(), 2);
    let reviewer: Value = serde_json::from_str(&wire[1]).unwrap();
    assert!(reviewer
        .get("tools")
        .is_none_or(|tools| tools == &json!([])));
    assert!(invoke_ipc(&view, "prepare_goal", start(&snapshot)).is_err());
    let mut next = start(&snapshot);
    next["request"]["expected_revision"] = progress["revision"].clone();
    next["request"]["action"] = json!({"kind":"resume"});
    assert!(invoke_ipc(&view, "prepare_goal", next.clone()).is_err());
    next["request"]["action"] = json!({"kind":"set","objective":"Check another build"});
    let replacement = invoke_ipc(&view, "prepare_goal", next.clone()).unwrap();
    assert_eq!(replacement["action"], "replace");
    assert_eq!(read(&view, &snapshot), saved);
    let old = approve(&next, &replacement);
    next["request"]["action"] = json!({"kind":"clear"});
    let clear = invoke_ipc(&view, "prepare_goal", next.clone()).unwrap();
    assert!(invoke_ipc(&view, "approve_goal", old).is_err());
    assert_eq!(clear["action"], "clear");
    assert_eq!(clear["objective"], OBJECTIVE);
    assert_eq!(clear["max_checks"], 0);
    assert_eq!(read(&view, &snapshot), saved);
    let approval = approve(&next, &clear);
    assert_eq!(
        invoke_ipc(&view, "approve_goal", approval.clone()).unwrap(),
        json!({"session_id":row.id,"cleared":true})
    );
    assert!(invoke_ipc(&view, "approve_goal", approval).is_err());
    assert_eq!(read(&view, &snapshot), empty);
    assert_eq!(non_title_requests(&provider), wire);
    assert_eq!(
        db.load_messages(row.id)
            .unwrap()
            .iter()
            .filter(|msg| msg.role == Role::User)
            .count(),
        1
    );
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_rejects_foreign_targets_hidden_text_non_interactive_or_stale_actions_before_launch()
{
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let snapshot = runtime.bootstrap().await.unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(runtime.clone());
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let request = start(&snapshot);
    for text in [
        "/goal",
        " \n /GOAL\tnew work",
        "\u{feff}/Goal=review",
        "/goal\nmore text",
        "\u{200f}/goal\u{202b}",
    ] {
        assert!(!crate::app::chat_window::external_text(text));
        assert!(runtime.send_prompt(text).await.is_err());
        assert!(runtime
            .send_prompt_to_session(&row.id.to_string(), text)
            .await
            .is_err());
    }
    assert!(crate::app::chat_window::external_text("/goalkeeper"));
    for (field, bad) in [
        ("/target/chat/session_id", json!(Uuid::new_v4())),
        ("/target/chat/workspace", json!("elsewhere")),
        ("/target/chat/model", json!(CHEAP_MODEL)),
        ("/target/chat/agent", json!("unknown")),
        ("/target/created_at", json!(0)),
        ("/target/mode", json!("plan")),
        ("/target/provider", json!("other")),
        ("/target/base_model", json!(CHEAP_MODEL)),
        ("/request_id", json!(Uuid::nil())),
        ("/expected_revision", json!(Uuid::new_v4())),
        ("/context/attachment_count", json!(1)),
        ("/context/fast", json!(true)),
        ("/context/access", json!("auto")),
        ("/action/objective", json!("")),
        ("/action/objective", json!("x".repeat(4001))),
        ("/action/objective", json!("contains desktop-test-key")),
        ("/action/objective", json!("hi\u{202e}x")),
        ("/action/objective", json!("/goal something")),
        ("/action/objective", json!("/btw hidden")),
        ("/action/objective", json!("/secret key")),
        ("/action", json!({"kind":"resume"})),
        ("/action", json!({"kind":"clear"})),
    ] {
        let mut bad_request = request.clone();
        *bad_request["request"].pointer_mut(field).unwrap() = bad;
        let reason = invoke_ipc(&view, "prepare_goal", bad_request)
            .unwrap_err()
            .to_string();
        assert!(!reason.contains("desktop-test-key") && !reason.contains("127.0.0.1"));
    }

    let prepare = || {
        approve(
            &request,
            &invoke_ipc(&view, "prepare_goal", request.clone()).unwrap(),
        )
    };
    for (field, bad) in [
        ("/target/chat/agent", json!("unknown")),
        ("/context/attachment_count", json!(1)),
        ("/context/fast", json!(true)),
        ("/context/access", json!("auto")),
    ] {
        let valid = prepare();
        let mut forged = valid.clone();
        *forged["approval"].pointer_mut(field).unwrap() = bad;
        assert!(invoke_ipc(&view, "approve_goal", forged).is_err());
        assert!(invoke_ipc(&view, "approve_goal", valid).is_err());
    }
    let pending = prepare();
    assert_eq!(
        invoke_ipc(
            &view,
            "cancel_goal_review",
            json!({"requestId":Uuid::new_v4()})
        )
        .unwrap(),
        false
    );
    assert_eq!(
        invoke_ipc(
            &view,
            "cancel_goal_review",
            json!({"requestId":request["request"]["request_id"]})
        )
        .unwrap(),
        true
    );
    assert!(invoke_ipc(&view, "approve_goal", pending).is_err());
    let pending = prepare();
    runtime.disconnect_aside();
    assert!(invoke_ipc(&view, "approve_goal", pending).is_err());
    let pending = prepare();
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    db.append_message(&Message::text(row.id, Role::User, "changed", 2))
        .unwrap();
    assert!(invoke_ipc(&view, "approve_goal", pending).is_err());
    let pending = prepare();
    let config = fixture.read_workspace_file("opencode.toml");
    fixture.write_workspace_file(
        "opencode.toml",
        &format!("{config}\n[permissions]\nsubagent = \"deny\"\n"),
    );
    assert!(invoke_ipc(&view, "approve_goal", pending).is_err());
    fixture.write_workspace_file("opencode.toml", &config);
    let pending = prepare();
    fixture
        .paths()
        .auth_store()
        .save_api_key("anthropic", "rotated-private")
        .unwrap();
    assert!(invoke_ipc(&view, "approve_goal", pending).is_err());
    fixture.seed_auth();
    let pending = prepare();
    runtime.new_session().await.unwrap();
    runtime.load_session(&row.id.to_string()).await.unwrap();
    assert!(invoke_ipc(&view, "approve_goal", pending).is_err());
    assert!(read(&view, &snapshot)["goal"].is_null());
    assert!(provider.requests().is_empty());
    assert_eq!(db.load_messages(row.id).unwrap().len(), 1);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_custom_primary_may_narrow_both_interactive_checks() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(
        &fixture,
        "coach",
        "---\ndescription: Coach\nmode: primary\ntools: read\n---\nOnly read files.\n",
    );
    let (runtime, _) = start_runtime(&fixture).await;
    runtime.new_session().await.unwrap();
    let snapshot = runtime.set_agent("coach").await.unwrap();
    let args = start(&snapshot);
    let request = serde_json::from_value(args["request"].clone()).unwrap();
    assert!(runtime.prepare_goal(request).await.is_err());
    assert!(runtime
        .prepare_aside(
            Uuid::new_v4(),
            serde_json::from_value(target(&snapshot)).unwrap(),
            "Read again".into(),
            false
        )
        .await
        .is_err());
    assert!(provider.requests().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_requires_the_actual_running_goal_and_resume_gets_an_independent_review() {
    let (first, _held) = ScriptedTurn::gated(text_turn("This response should never complete."));
    let (normal, release) = ScriptedTurn::gated(text_turn("Ordinary response."));
    let provider = MockProvider::start(vec![
        first,
        ScriptedTurn::new(text_turn("Build completed.")),
        done(),
        normal,
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.unwrap().session;
    let snapshot = runtime.bootstrap().await.unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(runtime.clone());
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let request = start(&snapshot);
    let review = invoke_ipc(&view, "prepare_goal", request.clone()).unwrap();
    invoke_ipc(&view, "approve_goal", approve(&request, &review)).unwrap();
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    let active = read(&view, &snapshot);
    assert_eq!(active["goal"]["complete"], false);
    assert!(active["active_turn"].is_string());
    assert!(runtime.steer_prompt("/goal pause").await.is_err());
    assert!(runtime
        .steer_session_prompt(&session.id.to_string(), "/GOAL clear")
        .await
        .is_err());
    let mut resume = start(&snapshot);
    resume["request"]["action"] = json!({"kind":"resume"});
    resume["request"]["expected_revision"] = active["goal"]["revision"].clone();
    assert!(invoke_ipc(&view, "prepare_goal", resume.clone()).is_err());
    assert!(invoke_ipc(
        &view,
        "pause_goal",
        json!({"target":target(&snapshot),"turn":Uuid::new_v4()})
    )
    .is_err());
    assert!(runtime.bootstrap().await.unwrap().busy);
    let pause = json!({"target":target(&snapshot),"turn":active["active_turn"]});
    assert_eq!(
        invoke_ipc(&view, "pause_goal", pause.clone()).unwrap(),
        true
    );
    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let paused = read(&view, &snapshot);
    assert!(paused["active_turn"].is_null());
    assert_eq!(paused["goal"]["complete"], false);
    assert_eq!(paused["goal"]["objective"], OBJECTIVE);
    resume["request"]["expected_revision"] = paused["goal"]["revision"].clone();
    let approved = invoke_ipc(&view, "prepare_goal", resume.clone()).unwrap();
    assert_eq!(approved["action"], "resume");
    assert_eq!(approved["max_checks"], review["max_checks"]);
    assert_eq!(approved["objective"], OBJECTIVE);
    assert_eq!(non_title_requests(&provider).len(), 1);
    invoke_ipc(&view, "approve_goal", approve(&resume, &approved)).unwrap();
    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let done = read(&view, &snapshot);
    assert_eq!(done["goal"]["complete"], true);
    assert!(done["active_turn"].is_null());

    runtime.send_prompt("Ordinary prompt").await.unwrap();
    wait_for_turn_requests(&provider, 4, EVENT_TIMEOUT).await;
    assert!(read(&view, &snapshot)["active_turn"].is_null());
    assert!(invoke_ipc(&view, "pause_goal", pause).is_err());
    assert!(runtime.bootstrap().await.unwrap().busy);
    release.send(()).unwrap();
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_reload_the_goal_keeps_manual_control_and_a_concurrent_chat_keeps_its_access_choice()
{
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("goal.txt", "goal\n")),
        ScriptedTurn::new(write_tool_turn("other.txt", "other\n")),
        ScriptedTurn::new(text_turn("Other turn complete.")),
        ScriptedTurn::new(text_turn("Verified the goal.")),
        done(),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let other = runtime.new_session().await.unwrap().session;
    let session = runtime.new_session().await.unwrap().session;
    let snapshot = runtime.bootstrap().await.unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(runtime.clone());
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let request = start(&snapshot);
    let review = invoke_ipc(&view, "prepare_goal", request.clone()).unwrap();
    invoke_ipc(&view, "approve_goal", approve(&request, &review)).unwrap();
    let AgentEvent::PermissionRequested{request:pending}=wait_for_event(&sink,
        |event|matches!(event,AgentEvent::PermissionRequested{request} if request.session_id==session.id),
        EVENT_TIMEOUT).await.unwrap() else {panic!("missing goal permission")};
    runtime.disconnect_aside();
    assert!(read(&view, &snapshot)["active_turn"].is_string());
    runtime
        .send_prompt_to_session(&other.id.to_string(), "Change other.txt")
        .await
        .unwrap();
    let AgentEvent::PermissionRequested{request:ordinary}=wait_for_event(&sink,
        |event|matches!(event,AgentEvent::PermissionRequested{request} if request.session_id==other.id),
        EVENT_TIMEOUT).await.unwrap() else {panic!("missing ordinary permission")};
    let automatic = |id: Uuid| {
        invoke_ipc(
            &view,
            "reply_permission",
            json!({"requestId":id,"decision":"allow","automatic":true}),
        )
        .unwrap()
    };
    assert_eq!(automatic(pending.id), false);
    assert!(runtime
        .check_permission_pending(&pending.id.to_string())
        .await
        .unwrap());
    assert_eq!(automatic(ordinary.id), true);
    wait_for_turn_finished(&sink, other.id, EVENT_TIMEOUT).await;
    assert_eq!(fixture.read_workspace_file("other.txt"), "other\n");
    assert!(!fixture.workspace_root().join("goal.txt").exists());
    assert_eq!(automatic(pending.id), false);
    assert_eq!(
        invoke_ipc(
            &view,
            "reply_permission",
            json!({"requestId":pending.id,"decision":"allow"})
        )
        .unwrap(),
        true
    );
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(fixture.read_workspace_file("goal.txt"), "goal\n");
    assert_eq!(read(&view, &snapshot)["goal"]["complete"], true);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_the_main_window_pauses_a_goal_even_after_reload() {
    let (first, _held) = ScriptedTurn::gated(text_turn("Do not continue."));
    let provider = MockProvider::start(vec![first]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    runtime.new_session().await.unwrap();
    let snapshot = runtime.bootstrap().await.unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(runtime.clone());
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let request = start(&snapshot);
    let review = invoke_ipc(&view, "prepare_goal", request.clone()).unwrap();
    invoke_ipc(&view, "approve_goal", approve(&request, &review)).unwrap();
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    runtime.disconnect_aside();
    runtime.disconnect_reviews(true);
    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let paused = read(&view, &snapshot);
    assert!(paused["active_turn"].is_null());
    assert_eq!(paused["goal"]["complete"], false);
    assert_eq!(non_title_requests(&provider).len(), 1);
    runtime.shutdown().await;
    provider.shutdown().await;
}
