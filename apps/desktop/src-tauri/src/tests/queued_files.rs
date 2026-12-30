//! Automatic file queue admission through the real desktop runtime and IPC.
use super::*;
use crate::dto::SessionDto;
use opencode_storage::repository::SqliteRepository;

fn request(fixture: &WorkspaceFixture, row: &SessionDto, turn: Uuid) -> Value {
    json!({
        "session_id": row.id, "turn_id": turn,
        "workspace_path": workspace_key(&fixture.workspace), "created_at": row.created_at,
        "agent": "build", "mode": row.mode, "model": row.model_id,
        "prompt": "", "attachments": [{"name":"only.png", "media_type":"image/png", "data":TEST_PNG_BASE64}]
    })
}

fn calls(provider: &MockProvider) -> Vec<String> {
    provider
        .requests()
        .into_iter()
        .filter(|body| !body.contains("You create short titles"))
        .collect()
}

#[test]
fn desktop_send_futures_keep_runtime_startup_off_the_callers_stack() {
    // Measure the production entry points, including queue and session sends,
    // without constructing a runtime, opening any files or polling a future.
    fn bytes<F: std::future::Future>(
        _: impl FnOnce(&'static AppRuntime, crate::app::queued_files::Request) -> F,
    ) -> usize {
        std::mem::size_of::<F>()
    }
    let sizes = [
        ("displayed", bytes(|app, _| app.send_prompt("hello"))),
        (
            "attachment",
            bytes(|app, _| app.send_prompt_with_attachments("hello", Vec::new())),
        ),
        (
            "hidden",
            bytes(|app, _| app.send_prompt_to_session("session", "hello")),
        ),
        (
            "queued files",
            bytes(|app, request| app.send_queued_files(request, || true)),
        ),
    ];
    for (route, size) in sizes {
        assert!(
            size < 8192,
            "{route} send future is {size} bytes: {sizes:?}"
        );
    }
}

async fn deliver(host: &AppRuntime, value: Value) -> Result<crate::dto::SendPromptResult, String> {
    host.send_queued_files(serde_json::from_value(value).unwrap(), || true)
        .await
}

async fn completed(host: &AppRuntime, fixture: &WorkspaceFixture, row: &SessionDto) -> Value {
    let turn = host.send_prompt("primary").await.unwrap().turn_id.unwrap();
    wait_until_idle(host, EVENT_TIMEOUT).await;
    request(fixture, row, turn)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ipc_files_only_consumes_the_exact_completed_turn_once() {
    let (parent, release) = ScriptedTurn::gated(text_turn("parent"));
    let provider =
        MockProvider::start(vec![parent, ScriptedTurn::new(text_turn("follow-up"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, sink) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&host));
    let view = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let row = host.new_session().await.unwrap().session;
    let sent = host.send_prompt("visible primary").await.unwrap();
    let value = request(&fixture, &row, sent.turn_id.unwrap());
    let invoke = |value: Value| invoke_ipc(&view, "send_queued_files", json!({"request":value}));
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    assert!(invoke(value.clone()).is_err());
    release.send(()).unwrap();
    wait_for_turn_finished(&sink, row.id, EVENT_TIMEOUT).await;
    for label in ["settings", "chat-side"] {
        let child = WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap();
        assert_eq!(
            invoke_ipc(&child, "send_queued_files", json!({"request":value})).unwrap_err(),
            "This command is unavailable from this window."
        );
    }
    let mut wrong = value.clone();
    wrong["turn_id"] = json!(Uuid::new_v4());
    assert!(invoke(wrong).is_err());
    for key in ["fast", "overrides", "queue_target", "steer"] {
        let mut extra = value.clone();
        extra[key] = json!({});
        assert!(invoke(extra).is_err());
    }
    let receipt = invoke(value.clone()).unwrap();
    assert_eq!(receipt["session_id"], json!(row.id));
    assert_ne!(receipt["turn_id"], value["turn_id"]);
    assert!(invoke(value.clone()).is_err());
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    let snapshot = wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert!(invoke(value).is_err());
    assert_eq!(calls(&provider).len(), 2);
    assert!(calls(&provider)[1].contains(TEST_PNG_BASE64));
    let user = snapshot
        .messages
        .iter()
        .rev()
        .find(|message| message.role == Role::User)
        .unwrap();
    assert!(
        matches!(user.parts.as_slice(), [MessagePart::Image { name: Some(name), .. }] if name == "only.png")
    );
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_routes_commands_and_invalid_files_never_fall_back_to_text() {
    let cases = [
        ("agent", json!("another")),
        ("mode", json!("plan")),
        ("model", json!(CHEAP_MODEL)),
        ("workspace_path", json!("other")),
        ("session_id", json!(Uuid::new_v4())),
        ("created_at", json!(-1)),
        ("prompt", json!("  \u{200b}/custom argument")),
        ("prompt", json!("/connect key")),
        ("attachments", json!([])),
        (
            "attachments",
            json!([{"media_type":"image/png","data":"invalid%%"}]),
        ),
    ];
    let provider = MockProvider::start(
        cases
            .iter()
            .map(|_| ScriptedTurn::new(text_turn("ok")))
            .collect(),
    )
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, _) = start_runtime(&fixture).await;
    let row = host.new_session().await.unwrap().session;
    for (index, (field, wrong)) in cases.into_iter().enumerate() {
        let mut original = completed(&host, &fixture, &row).await;
        original["prompt"] = json!("private attachment caption");
        let mut modified = original.clone();
        modified[field] = wrong;
        assert!(deliver(&host, modified).await.is_err(), "{field}");
        assert!(deliver(&host, original).await.is_err(), "reused {field}");
        assert_eq!(calls(&provider).len(), index + 1);
    }
    assert!(calls(&provider)
        .iter()
        .all(|request| !request.contains("private attachment caption")));
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hidden_parent_or_a_revoked_display_cannot_resume_with_files() {
    let provider =
        MockProvider::start((0..6).map(|_| ScriptedTurn::new(text_turn("ok"))).collect()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, _) = start_runtime(&fixture).await;
    let row = host.new_session().await.unwrap().session;
    let turn = host
        .send_prompt_to_session(&row.id.to_string(), "hidden route")
        .await
        .unwrap();
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert!(
        deliver(&host, request(&fixture, &row, turn.turn_id.unwrap()))
            .await
            .is_err()
    );

    let switched = completed(&host, &fixture, &row).await;
    host.new_session().await.unwrap();
    host.load_session(&row.id.to_string()).await.unwrap();
    assert!(deliver(&host, switched).await.is_err());
    let changed = completed(&host, &fixture, &row).await;
    host.switch_mode(AgentMode::Plan).await.unwrap();
    host.switch_mode(AgentMode::Build).await.unwrap();
    assert!(deliver(&host, changed).await.is_err());
    let stale = completed(&host, &fixture, &row).await;
    host.disconnect_aside();
    assert!(deliver(&host, stale).await.is_err());
    let previous = completed(&host, &fixture, &row).await;
    let current = completed(&host, &fixture, &row).await;
    assert!(deliver(&host, previous).await.is_err());
    assert!(host
        .send_queued_files(serde_json::from_value(current.clone()).unwrap(), || false)
        .await
        .is_err());
    assert!(deliver(&host, current).await.is_err());
    assert_eq!(calls(&provider).len(), 6);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rechecks_document_history_owner_and_visibility_after_runtime_build() {
    let provider =
        MockProvider::start((0..4).map(|_| ScriptedTurn::new(text_turn("ok"))).collect()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, _) = start_runtime(&fixture).await;
    let row = host.new_session().await.unwrap().session;
    let id = row.id;
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();

    let stale = completed(&host, &fixture, &row).await;
    let reload = Arc::clone(&host);
    host.after_next_turn_build(move || reload.disconnect_aside())
        .await;
    assert!(deliver(&host, stale).await.is_err());

    let changed = completed(&host, &fixture, &row).await;
    let writer = repo.clone();
    host.after_next_turn_build(move || {
        writer
            .append_message(&Message::text(id, Role::User, "outside update", 1))
            .unwrap();
    })
    .await;
    assert!(deliver(&host, changed).await.is_err());

    let lost = completed(&host, &fixture, &row).await;
    let shown = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let hide = Arc::clone(&shown);
    host.after_next_turn_build(move || hide.store(false, std::sync::atomic::Ordering::Release))
        .await;
    assert!(host
        .send_queued_files(serde_json::from_value(lost).unwrap(), move || shown
            .load(std::sync::atomic::Ordering::Acquire))
        .await
        .is_err());

    let moved = completed(&host, &fixture, &row).await;
    let destination = workspace_key(&fixture.add_workspace("other"));
    let writer = repo.clone();
    host.after_next_turn_build(move || {
        writer.move_session_to_workspace(id, destination).unwrap();
    })
    .await;
    assert!(deliver(&host, moved).await.is_err());
    assert_eq!(calls(&provider).len(), 4);
    assert!(repo
        .load_messages(id)
        .unwrap()
        .iter()
        .flat_map(|message| &message.parts)
        .all(|part| !matches!(part, MessagePart::Image { .. })));
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn denied_cancelled_and_failed_primary_turns_do_not_authorize_followups() {
    let (blocked, release) = ScriptedTurn::gated(text_turn("never sent"));
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("deny.txt", "not approved")),
        ScriptedTurn::new(text_turn("answered after denial")),
        blocked,
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, sink) = start_runtime(&fixture).await;
    let row = host.new_session().await.unwrap().session;
    let denied = host.send_prompt("write deny.txt").await.unwrap();
    let event = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .unwrap();
    let AgentEvent::PermissionRequested {
        request: permission,
    } = event
    else {
        unreachable!()
    };
    assert!(host
        .reply_permission(&permission.id.to_string(), PermissionDecision::Deny)
        .await
        .unwrap());
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert_eq!(calls(&provider).len(), 2);
    assert!(!fixture.workspace.join("deny.txt").exists());
    assert!(
        deliver(&host, request(&fixture, &row, denied.turn_id.unwrap()))
            .await
            .is_err()
    );

    let cancelled = host.send_prompt("cancel me").await.unwrap();
    wait_for_turn_requests(&provider, 3, EVENT_TIMEOUT).await;
    assert!(host.cancel_turn().await.unwrap());
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    drop(release);
    assert!(
        deliver(&host, request(&fixture, &row, cancelled.turn_id.unwrap()))
            .await
            .is_err()
    );
    // A deliberately exhausted provider returns a non-retryable HTTP error.
    let failed = host.send_prompt("fails").await.unwrap();
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert!(
        deliver(&host, request(&fixture, &row, failed.turn_id.unwrap()))
            .await
            .is_err()
    );
    assert_eq!(calls(&provider).len(), 4);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_claims_admit_only_one_attachment_and_use_fresh_permission_checks() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("ok")),
        ScriptedTurn::new(write_tool_turn("fresh.txt", "not approved")),
        ScriptedTurn::new(text_turn("done")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, sink) = start_runtime(&fixture).await;
    let row = host.new_session().await.unwrap().session;
    let mut value = completed(&host, &fixture, &row).await;
    value["prompt"] = json!("write fresh.txt");
    let (first, second) = tokio::join!(deliver(&host, value.clone()), deliver(&host, value));
    assert_ne!(first.is_ok(), second.is_ok(), "{first:?} {second:?}");
    let event = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .unwrap();
    let AgentEvent::PermissionRequested {
        request: permission,
    } = event
    else {
        unreachable!()
    };
    assert_eq!(permission.session_id, row.id);
    assert!(host
        .reply_permission(&permission.id.to_string(), PermissionDecision::Deny)
        .await
        .unwrap());
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert!(!fixture.workspace.join("fresh.txt").exists());
    assert_eq!(calls(&provider).len(), 3);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_primary_requires_its_effective_model_and_unchanged_provider() {
    let provider =
        MockProvider::start((0..4).map(|_| ScriptedTurn::new(text_turn("ok"))).collect()).await;
    let replacement = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(
        &fixture,
        "compact",
        &format!(
            "---\ndescription: Compact\nmode: primary\nmodel: {CHEAP_MODEL}\n---\nStay concise.\n"
        ),
    );
    let (host, _) = start_runtime(&fixture).await;
    let row = host.new_session().await.unwrap().session;
    let selected = host.set_agent("compact").await.unwrap();
    assert_eq!(selected.model_id, CHEAP_MODEL);
    assert_ne!(row.model_id, selected.model_id);
    let mut wrong = completed(&host, &fixture, &row).await;
    wrong["agent"] = json!("compact");
    assert!(deliver(&host, wrong).await.is_err());
    let mut correct = completed(&host, &fixture, &row).await;
    correct["agent"] = json!("compact");
    correct["model"] = json!(selected.model_id);
    deliver(&host, correct).await.unwrap();
    wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert!(calls(&provider)[2].contains(TEST_PNG_BASE64));
    assert!(request_system_text(&calls(&provider)[2]).contains("Stay concise."));
    let mut stale = completed(&host, &fixture, &row).await;
    stale["agent"] = json!("compact");
    stale["model"] = json!(selected.model_id);
    let file = fixture.paths.model_catalog.clone().unwrap();
    let new_provider = replacement.base_url.clone();
    host.after_next_turn_build(move || write_models(&file, &new_provider))
        .await;
    assert!(deliver(&host, stale).await.is_err());
    assert_eq!(calls(&provider).len(), 4);
    assert!(calls(&replacement).is_empty());
    host.shutdown().await;
    replacement.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steering_an_otherwise_successful_parent_requires_manual_file_review() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("approved.txt", "approved")),
        ScriptedTurn::new(text_turn("done")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, _) = start_runtime(&fixture).await;
    let row = host.new_session().await.unwrap().session;
    let turn = host.send_prompt("write approved.txt").await.unwrap();
    let pending = wait_for_pending_permission(&host).await;
    let steer = host.steer_prompt("an additional question").await.unwrap();
    assert!(host
        .reply_permission(&pending.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    let idle = wait_until_idle(&host, EVENT_TIMEOUT).await;
    assert!(idle
        .messages
        .iter()
        .any(|message| message.id == steer.message_id));
    assert!(
        deliver(&host, request(&fixture, &row, turn.turn_id.unwrap()))
            .await
            .is_err()
    );
    assert_eq!(calls(&provider).len(), 2);
    host.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_receipt_and_replaced_checkout_are_refused_even_with_identical_settings() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("ok")),
        ScriptedTurn::new(text_turn("ok")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (host, _) = start_runtime(&fixture).await;
    let row = host.new_session().await.unwrap().session;
    let expired = completed(&host, &fixture, &row).await;
    host.expire_queued_files().await;
    assert!(deliver(&host, expired).await.is_err());

    let swapped = completed(&host, &fixture, &row).await;
    let root = fixture.workspace.clone();
    host.after_next_turn_build(move || {
        let config = std::fs::read(root.join("opencode.toml")).unwrap();
        std::fs::rename(&root, root.with_extension("previous")).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("opencode.toml"), config).unwrap();
    })
    .await;
    assert!(deliver(&host, swapped).await.is_err());
    assert_eq!(calls(&provider).len(), 2);
    host.shutdown().await;
    provider.shutdown().await;
}
