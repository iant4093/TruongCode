//! Deterministic barriers at the real permission boundary keep each
//! scripted turn open until all owner and handoff checks have run.
use super::*;
use crate::app::steering::STALE;

const CURRENT: &str = "current_steer_turn";
const DELIVER: &str = "steer_active_turn";
const CHECK: &str = "queued_steer_delivered";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steering_uses_the_visible_primary_turn_and_never_redirects_to_a_later_turn() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("first.txt", "first\n")),
        ScriptedTurn::new(text_turn("first ok")),
        ScriptedTurn::new(write_tool_turn("second.txt", "second\n")),
        ScriptedTurn::new(text_turn("second ok")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, _sink) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let session = host.new_session().await.unwrap().session;
    let target = json!({"workspace_path":workspace_key(&fixture.workspace),"session_id":session.id,"created_at":session.created_at});
    let current = || invoke_ipc(&main, CURRENT, json!({"request":target}));
    let args = |id: Uuid, text: &str| {
        let mut request = target.clone();
        request["turn_id"] = json!(id);
        request["prompt"] = json!(text);
        json!({"request":request})
    };
    let receipt = |id: Uuid, text: &str| {
        let mut request = target.clone();
        request["message_id"] = json!(id);
        request["prompt"] = json!(text);
        json!({"request":request})
    };
    for prompt in [
        "/secret private",
        "\u{200e}/connect=private",
        "\u{ad}/SECRET\u{200b}private",
    ] {
        let error = host.send_prompt(prompt).await.unwrap_err();
        assert!(!error.contains("private"));
    }
    assert_eq!(provider.request_count(), 0);
    assert_eq!(current().unwrap(), Value::Null);
    let idle = invoke_ipc(&main, "bootstrap", json!({})).unwrap();
    assert_eq!(idle.get("steer_turn_id"), Some(&Value::Null));
    let first = host
        .send_prompt("first step")
        .await
        .unwrap()
        .turn_id
        .unwrap();
    let pending = wait_for_pending_permission(&host).await;
    assert_eq!(current().unwrap(), json!(first));
    assert_eq!(host.bootstrap().await.unwrap().steer_turn_id, Some(first));
    let refused = args(first, "never deliver this");
    for label in ["settings", "chat-side"] {
        let child = WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap();
        for (command, payload) in [
            (CURRENT, json!({"request":target})),
            (DELIVER, refused.clone()),
            (CHECK, receipt(Uuid::new_v4(), "queued message")),
        ] {
            assert_eq!(
                invoke_ipc(&child, command, payload).unwrap_err(),
                "This command is unavailable from this window."
            );
        }
    }
    for (key, value) in [
        ("session_id", json!(Uuid::new_v4())),
        ("created_at", json!(session.created_at + 1)),
        ("workspace_path", json!("/other")),
    ] {
        let mut wrong = target.clone();
        wrong[key] = value.clone();
        assert_eq!(
            invoke_ipc(&main, CURRENT, json!({"request":wrong})).unwrap_err(),
            STALE
        );
        let mut wrong = refused.clone();
        wrong["request"][key] = value;
        assert_eq!(invoke_ipc(&main, DELIVER, wrong).unwrap_err(), STALE);
    }
    let mut extra = refused.clone();
    extra["request"]["model"] = json!("different");
    assert!(invoke_ipc(&main, DELIVER, extra).is_err());
    assert!(invoke_ipc(&main, DELIVER, args(first, "/goal pause")).is_err());
    assert!(invoke_ipc(&main, DELIVER, args(first, "/btw status")).is_err());
    assert!(invoke_ipc(&main, DELIVER, args(first, "/side status")).is_err());
    assert_eq!(
        invoke_ipc(&main, DELIVER, args(Uuid::new_v4(), "wrong turn")).unwrap_err(),
        STALE
    );

    for prompt in [
        "/secret private",
        "\u{2066}/connect=private",
        "\u{e0001}/CONNECT\u{200b}private",
    ] {
        assert!(!invoke_ipc(&main, DELIVER, args(first, prompt))
            .unwrap_err()
            .to_string()
            .contains("private"));
        assert!(host.steer_prompt(prompt).await.is_err());
        assert!(host
            .steer_session_prompt(&session.id.to_string(), prompt)
            .await
            .is_err());
    }
    let other = host.new_session().await.unwrap();
    assert_eq!(other.steer_turn_id, None);
    assert_eq!(current().unwrap_err(), STALE);
    assert_eq!(
        invoke_ipc(&main, DELIVER, refused.clone()).unwrap_err(),
        STALE
    );
    let back = host.load_session(&session.id.to_string()).await.unwrap();
    assert_eq!(back.steer_turn_id, Some(first));
    assert_eq!(current().unwrap(), json!(first));
    let text = "an accepted message from the first queue";
    let accepted = invoke_ipc(&main, DELIVER, args(first, text)).unwrap();
    assert_eq!(accepted["session_id"], json!(session.id));
    let message = Uuid::parse_str(accepted["message_id"].as_str().unwrap()).unwrap();
    let delivered = || invoke_ipc(&main, CHECK, receipt(message, text)).unwrap();
    // A valid receipt alone never proves delivery. The permission barrier is
    // still up, so the runner has no chance to have written this message.
    assert_eq!(delivered(), Value::Null);
    assert!(host
        .reply_permission(&pending.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    let finished = wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert_eq!(finished.steer_turn_id, None);
    assert_eq!(current().unwrap(), Value::Null);
    assert!(finished.messages.iter().any(|row| row.id == message
        && row.role == Role::User
        && row.parts == [MessagePart::text(text)]));
    assert_eq!(
        invoke_ipc(&main, DELIVER, refused.clone()).unwrap_err(),
        STALE
    );

    assert_eq!(delivered(), json!(true));
    for (key, value) in [
        ("created_at", json!(session.created_at + 1)),
        ("workspace_path", json!("/another")),
        ("session_id", json!(Uuid::new_v4())),
        ("message_id", json!(Uuid::new_v4())),
        ("prompt", json!("different")),
        ("prompt", json!(format!(" {text}"))),
        ("prompt", json!("/secret never")),
    ] {
        let mut bad = receipt(message, text);
        bad["request"][key] = value;
        assert_eq!(invoke_ipc(&main, CHECK, bad).unwrap(), Value::Null);
    }
    // Even an exact arbitrary history match is never a steer receipt.
    assert_eq!(
        invoke_ipc(&main, CHECK, receipt(finished.messages[0].id, "first step")).unwrap(),
        Value::Null
    );
    let hidden = host.new_session().await.unwrap();
    assert_ne!(hidden.session.id, session.id);
    assert_eq!(delivered(), json!(true));
    host.load_session(&session.id.to_string()).await.unwrap();

    let second = host
        .send_prompt("next step")
        .await
        .unwrap()
        .turn_id
        .unwrap();
    let next = wait_for_pending_permission(&host).await;
    assert_ne!(first, second);
    assert_eq!(current().unwrap(), json!(second));
    assert_eq!(invoke_ipc(&main, DELIVER, refused).unwrap_err(), STALE);
    assert!(host
        .reply_permission(&next.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    let final_state = wait_until_idle(&host, EVENT_TIMEOUT).await;
    let json = serde_json::to_string(&final_state.messages).unwrap();
    assert!(!json.contains("never deliver this") && !json.contains("wrong turn"));
    assert_eq!(json.matches(text).count(), 1);
    assert_eq!(non_title_requests(&provider).len(), 4);
    assert!(!provider
        .requests()
        .iter()
        .any(|r| r.contains("never deliver this")));
    host.shutdown().await;
    provider.shutdown().await;
}

#[test]
fn steering_setup_actions_reject_credentials_without_shadowing_longer_names() {
    use crate::app::chat_window::external_text;
    for sep in [
        " ",
        "\t",
        "\u{0}",
        "\u{ad}",
        "\u{180e}",
        "\u{2065}",
        "\u{feff}",
        "\u{1d173}",
        "\u{e007f}",
    ] {
        for name in ["/secret", "/connect", "/btw", "/side", "/goal"] {
            assert!(!external_text(&format!("{sep}{name}{sep}private")));
            assert!(!external_text(&format!("{sep}{name}=private")));
        }
    }
    for text in [
        "/connection",
        "/secrets list",
        "/goalkeeper x",
        "look at /secret commands",
    ] {
        assert!(external_text(text), "{text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steering_cancelled_after_acceptance_confirms_absence_only_after_run_ends() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(write_tool_turn(
        "cancelled.txt",
        "never",
    ))])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, _sink) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let session = host.new_session().await.unwrap().session;
    let start = host.send_prompt("a cancellable step").await.unwrap();
    let _pending = wait_for_pending_permission(&host).await;
    let text = "retain this queued message";
    let mut request = json!({"workspace_path":workspace_key(&fixture.workspace),
        "session_id":session.id,"created_at":session.created_at,
        "turn_id":start.turn_id.unwrap(),"prompt":text});
    let accepted = invoke_ipc(&main, DELIVER, json!({"request":request})).unwrap();
    request.as_object_mut().unwrap().remove("turn_id");
    request["message_id"] = accepted["message_id"].clone();
    let delivered = || invoke_ipc(&main, CHECK, json!({"request":request})).unwrap();
    assert_eq!(delivered(), Value::Null);
    assert!(host.cancel_turn().await.unwrap());
    let finished = wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert!(finished
        .messages
        .iter()
        .all(|row| json!(row.id) != accepted["message_id"]));
    assert_eq!(delivered(), json!(false));
    assert!(non_title_requests(&provider)
        .iter()
        .all(|body| !body.contains(text)));
    assert!(!fixture.workspace.join("cancelled.txt").exists());
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steering_withdrawal_only_claims_the_exact_visible_pending_receipt_and_keeps_fifo() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("approved.txt", "done\n")),
        ScriptedTurn::new(text_turn("finished")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, _) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let session = host.new_session().await.unwrap().session;
    let turn = host.send_prompt("start").await.unwrap().turn_id.unwrap();
    let pending = wait_for_pending_permission(&host).await;
    let origin = json!({"workspace_path":workspace_key(&fixture.workspace),"session_id":session.id,"created_at":session.created_at,"turn_id":turn});
    let steer = |text: &str| {
        let mut payload = origin.clone();
        payload["prompt"] = json!(text);
        let result = invoke_ipc(&main, DELIVER, json!({"request":payload})).unwrap();
        Uuid::parse_str(result["message_id"].as_str().unwrap()).unwrap()
    };
    let first = steer("first visible followup");
    let removed = steer("withdraw this exact message");
    let last = steer("last visible followup");
    let mut request = origin.clone();
    request["message_id"] = json!(removed);
    const WITHDRAW: &str = "withdraw_active_steer";
    let args = json!({"request":request});
    let withdraw = || invoke_ipc(&main, WITHDRAW, args.clone()).unwrap();
    for name in ["settings", "chat-side"] {
        let child = WebviewWindowBuilder::new(&app, name, Default::default())
            .build()
            .unwrap();
        assert_eq!(
            invoke_ipc(&child, WITHDRAW, args.clone()).unwrap_err(),
            "This command is unavailable from this window."
        );
    }
    for (key, value) in [
        ("turn_id", json!(Uuid::new_v4())),
        ("workspace_path", json!("/another")),
        ("created_at", json!(session.created_at + 1)),
        ("session_id", json!(Uuid::new_v4())),
        ("message_id", json!(Uuid::new_v4())),
    ] {
        let mut wrong = args.clone();
        wrong["request"][key] = value;
        assert_eq!(invoke_ipc(&main, WITHDRAW, wrong).unwrap(), false);
    }
    let mut invalid = args.clone();
    invalid["request"]["prompt"] = json!("secret-text");
    assert!(!invoke_ipc(&main, WITHDRAW, invalid)
        .unwrap_err()
        .to_string()
        .contains("secret-text"));
    host.new_session().await.unwrap();
    assert_eq!(withdraw(), false);
    host.load_session(&session.id.to_string()).await.unwrap();
    let repo =
        opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture)).unwrap();
    repo.set_session_archived(session.id, true).unwrap();
    assert_eq!(withdraw(), false);
    repo.set_session_archived(session.id, false).unwrap();
    assert_eq!(withdraw(), true);
    assert_eq!(withdraw(), false);
    let mut check = request;
    check.as_object_mut().unwrap().remove("turn_id");
    check["prompt"] = json!("withdraw this exact message");
    let delivered = || invoke_ipc(&main, CHECK, json!({"request":check})).unwrap();
    // A lost withdrawal response cannot be interpreted as a second approval.
    assert_eq!(delivered(), Value::Null);
    assert!(host
        .reply_permission(&pending.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    let done = wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert_eq!(delivered(), false);
    let ids = done
        .messages
        .iter()
        .filter(|m| [first, last, removed].contains(&m.id))
        .map(|m| m.id)
        .collect::<Vec<_>>();
    assert_eq!(ids, [first, last]);
    for id in [first, removed, last] {
        let mut late = args.clone();
        late["request"]["message_id"] = json!(id);
        assert_eq!(invoke_ipc(&main, WITHDRAW, late).unwrap(), false);
    }
    assert_eq!(non_title_requests(&provider).len(), 2);
    assert!(!provider
        .requests()
        .iter()
        .any(|r| r.contains("withdraw this exact message")));
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewinding_an_injected_steer_stops_the_delayed_reply_even_after_restoring_the_row() {
    for restore in [false, true] {
        let (first, go) = ScriptedTurn::gated(text_turn("first answer"));
        let (second, finish) = ScriptedTurn::gated(text_turn("reply to removed input"));
        let provider = MockProvider::start(vec![first, second]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let (host, _) = start_runtime(&fixture).await;
        let owner = host.new_session().await.unwrap().session.id;
        let db = opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture))
            .unwrap();
        host.send_prompt("first question").await.unwrap();
        wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
        let earlier = host
            .steer_prompt("also check the first result")
            .await
            .unwrap();
        let last = host
            .steer_prompt("this second request changes the answer")
            .await
            .unwrap();
        go.send(()).unwrap();
        wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
        assert!(non_title_requests(&provider)[1].contains("this second request"));
        let other = host.new_session().await.unwrap().session.id;
        assert_ne!(owner, other);
        let before = db.load_messages(owner).unwrap();
        assert_eq!(before.last().unwrap().id, last.message_id);
        let plan = db.plan_rewind_to_message(owner, last.message_id).unwrap();
        db.apply_rewind(&plan).unwrap();
        if restore {
            db.append_message(before.last().unwrap()).unwrap();
        }
        let retained = db.load_messages(owner).unwrap();
        assert!(retained.iter().any(|m| m.id == earlier.message_id));
        assert_eq!(retained.iter().any(|m| m.id == last.message_id), restore);
        finish.send(()).unwrap();
        let state = wait_until_idle(&host, EVENT_TIMEOUT).await;
        assert_eq!(state.session.unwrap().id, other);
        assert!(state.messages.is_empty());
        assert_eq!(db.load_messages(owner).unwrap(), retained);
        let back = host.load_session(&owner.to_string()).await.unwrap();
        assert_eq!(back.messages.len(), retained.len());
        assert_eq!(non_title_requests(&provider).len(), 2);
        host.shutdown().await;
        provider.shutdown().await;
    }
}
