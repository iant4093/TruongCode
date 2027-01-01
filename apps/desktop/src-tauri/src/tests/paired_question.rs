use super::*;
use crate::remote::{
    build_router,
    tests::{csrf_headers, raw_send},
    RemoteAuth, RemoteContext, DEFAULT_PORT,
};
use axum::http::StatusCode;

struct Paired {
    router: axum::Router,
    headers: Vec<(String, String)>,
}
impl Paired {
    fn new(runtime: &Arc<AppRuntime>) -> Self {
        let auth = Arc::new(RemoteAuth::new());
        let headers = csrf_headers(&auth.issue_session());
        let router = build_router(Arc::new(RemoteContext::new(
            runtime.clone(),
            auth,
            DEFAULT_PORT,
        )));
        Self { router, headers }
    }
    async fn read(&self) -> Value {
        let (status, _, state, _) =
            raw_send(&self.router, "GET", "/api/state", &self.headers, None).await;
        assert_eq!(status, StatusCode::OK);
        state
    }
    async fn reply(&self, body: &Value, expected: StatusCode) -> Value {
        let (status, _, value, text) = raw_send(
            &self.router,
            "POST",
            "/api/question",
            &self.headers,
            Some(body.clone()),
        )
        .await;
        if !status.is_success() {
            assert!(!text.contains("PRIVATE_REPLY"));
        }
        assert_eq!(status, expected, "{value}");
        value
    }
}

fn answer(state: &Value) -> Value {
    let view = &state["snapshot"];
    let pending = &state["pendingQuestion"];
    json!({
        "target":{
            "chat":{"session_id":view["session"]["id"],"workspace":view["workspace_path"],
                "agent":view["agent"],"model":view["model_id"]},
            "mode":view["mode"],"turn":view["active_turn_id"]
        },
        "questionId":pending["id"],"createdAt":pending["created_at"],
        "action":"answer","answers":two_question_answers(),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paired_question_is_bound_to_one_live_turn_and_retries_without_dropping_the_form() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(question_tool_turn("tool_q_private", &two_question_args())),
        ScriptedTurn::new(text_turn("Research resumed")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let phone = Paired::new(&runtime);
    let accepted = runtime.send_prompt("Choose a stack").await.unwrap();
    let q = wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT)
        .await
        .remove(0);
    let state = phone.read().await;
    assert_eq!(
        state["pendingQuestion"],
        json!({
            "id":q.id,"session_id":accepted.session_id,"created_at":q.created_at,"questions":q.questions
        })
    );
    let body = answer(&state);
    for (pointer, value) in [
        ("/target/chat/session_id", json!(Uuid::new_v4())),
        ("/target/chat/workspace", json!("/elsewhere")),
        ("/target/chat/agent", json!("other")),
        ("/target/chat/model", json!("another")),
        ("/target/mode", json!("plan")),
        ("/target/turn", json!(Uuid::new_v4())),
        ("/questionId", json!(Uuid::new_v4())),
        ("/createdAt", json!(q.created_at + 1)),
    ] {
        let mut stale = body.clone();
        *stale.pointer_mut(pointer).unwrap() = value;
        phone.reply(&stale, StatusCode::CONFLICT).await;
        assert_eq!(runtime.pending_questions(), vec![q.clone()]);
    }
    for values in [
        json!([{"selected":[0]}]),
        json!([{"selected":[0,1]},{"selected":[1]}]),
        json!([{"selected":[1]},{"selected":[2,2],"custom":"PRIVATE_REPLY"}]),
        json!([{"selected":[5]},{"selected":[0]}]),
        json!([{"selected":[]},{"selected":[0]}]),
        json!([{"selected":[],"custom":"PRIVATE_REPLY".repeat(100)},{"selected":[0]}]),
    ] {
        let mut invalid = body.clone();
        invalid["answers"] = values;
        phone.reply(&invalid, StatusCode::BAD_REQUEST).await;
        assert_eq!(runtime.pending_questions(), vec![q.clone()]);
    }
    assert_eq!(non_title_requests(&provider).len(), 1);
    let result = phone.reply(&body, StatusCode::OK).await;
    assert_eq!(
        result["questionResult"],
        json!({"id":q.id,"status":"answered"})
    );
    assert!(result.get("pendingQuestion").is_none());
    phone.reply(&body, StatusCode::CONFLICT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    for label in ["Svelte", "Auth", "Search", "SSO"] {
        assert!(requests[1].contains(label), "{label}");
    }
    assert!(!requests[1].contains("PRIVATE_REPLY"));
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paired_question_never_follows_another_display_or_a_later_question_and_skip_is_explicit() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(question_tool_turn("tool_qa", &two_question_args())),
        ScriptedTurn::new(question_tool_turn("tool_qb", &two_question_args())),
        ScriptedTurn::new(text_turn("B continued")),
        ScriptedTurn::new(text_turn("A continued")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let a = runtime.new_session().await.unwrap().session.id;
    let b = runtime.new_session().await.unwrap().session.id;
    let phone = Paired::new(&runtime);
    runtime.load_session(&a.to_string()).await.unwrap();
    runtime.send_prompt("Choose A").await.unwrap();
    wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT).await;
    let first = answer(&phone.read().await);
    runtime.load_session(&b.to_string()).await.unwrap();
    assert!(phone.read().await.get("pendingQuestion").is_none());
    phone.reply(&first, StatusCode::CONFLICT).await;
    runtime.send_prompt("Choose B").await.unwrap();
    wait_for_pending_questions(&runtime, 2, EVENT_TIMEOUT).await;
    let second = phone.read().await;
    let mut skip = answer(&second);
    assert_eq!(second["pendingQuestion"]["session_id"], json!(b));
    assert_ne!(first["questionId"], skip["questionId"]);
    let mut wrong = first.clone();
    wrong["target"] = skip["target"].clone();
    phone.reply(&wrong, StatusCode::CONFLICT).await;
    skip.as_object_mut().unwrap().remove("answers");
    skip["action"] = json!("skip");
    assert_eq!(
        phone.reply(&skip, StatusCode::OK).await["questionResult"],
        json!({"id":skip["questionId"],"status":"skipped"})
    );
    wait_for_turn_requests(&provider, 3, EVENT_TIMEOUT).await;
    assert_eq!(runtime.pending_questions().len(), 1);
    runtime.load_session(&a.to_string()).await.unwrap();
    let restored = phone.read().await;
    assert_eq!(answer(&restored), first);
    runtime
        .answer_question(
            first["questionId"].as_str().unwrap(),
            &two_question_answers(),
        )
        .await
        .unwrap();
    phone.reply(&first, StatusCode::CONFLICT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(runtime.pending_questions().is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paired_question_is_suppressed_during_secret_review_and_retires_on_cancellation() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(question_tool_turn(
        "tool_gate",
        &two_question_args(),
    ))])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let phone = Paired::new(&runtime);
    let accepted = runtime.send_prompt("Pause for input").await.unwrap();
    wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT).await;
    let request = answer(&phone.read().await);
    let broker = runtime.secret_request_broker();
    let secret = broker
        .ask(
            accepted.session_id,
            "private".to_owned(),
            fixture.workspace.clone(),
            crate::secret_requests::validate_secret_request("EXAMPLE_TEST_INPUT", None, None)
                .unwrap(),
        )
        .unwrap();
    let blocked = phone.read().await;
    assert!(blocked.get("pendingQuestion").is_none());
    assert!(!blocked.to_string().contains("EXAMPLE_TEST_INPUT"));
    phone.reply(&request, StatusCode::CONFLICT).await;
    assert_eq!(runtime.pending_questions().len(), 1);
    assert!(broker.abandon(secret.id()));
    assert_eq!(answer(&phone.read().await), request);
    assert!(runtime.cancel_turn().await.unwrap());
    phone.reply(&request, StatusCode::CONFLICT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(phone.read().await.get("pendingQuestion").is_none());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paired_question_waits_for_visible_permissions_even_when_its_sheet_was_already_open() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(question_tool_turn("tool_hold", &two_question_args())),
        ScriptedTurn::new(write_tool_turn("user-controlled.txt", "must be denied")),
        ScriptedTurn::new(text_turn("Permission settled")),
        ScriptedTurn::new(text_turn("Question settled")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let a = runtime.new_session().await.unwrap().session.id;
    let b = runtime.new_session().await.unwrap().session.id;
    let phone = Paired::new(&runtime);
    runtime.load_session(&a.to_string()).await.unwrap();
    runtime.send_prompt("Pick a stack").await.unwrap();
    wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT).await;
    let request = answer(&phone.read().await);
    runtime.load_session(&b.to_string()).await.unwrap();
    runtime.send_prompt("Write the file").await.unwrap();
    let permission = wait_for_pending_permission(&runtime).await;
    runtime.load_session(&a.to_string()).await.unwrap();
    let blocked = phone.read().await;
    assert!(blocked.get("pendingQuestion").is_none());
    assert_eq!(blocked["pendingPermissions"][0]["id"], json!(permission.id));
    phone.reply(&request, StatusCode::CONFLICT).await;
    assert_eq!(runtime.pending_questions().len(), 1);
    assert!(runtime
        .reply_permission(
            &permission.id.to_string(),
            opencode_core::permission::PermissionDecision::Deny
        )
        .await
        .unwrap());
    wait_for_turn_requests(&provider, 3, EVENT_TIMEOUT).await;
    assert_eq!(answer(&phone.read().await), request);
    phone.reply(&request, StatusCode::OK).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!fixture.workspace.join("user-controlled.txt").exists());
    runtime.shutdown().await;
    provider.shutdown().await;
}
