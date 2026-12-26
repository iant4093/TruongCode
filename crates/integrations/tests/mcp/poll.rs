//! The transport must see exactly one events/poll per reviewed page.
use super::*;
use opencode_integrations::mcp::{
    McpProtocol, McpTimeout, PollMcpEventsTool, POLL_MCP_EVENTS_TOOL,
};
use tokio::sync::Notify;

const SECRET: &str = "secret-argument-4982";
const CURSOR: &str = "private-cursor-7123";
const NAME: &str = "job.finished";

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Normal,
    Rotate,
    Duplicate,
    Unsupported,
    Rejected(u16),
    Hold,
}

#[derive(Default)]
struct Gate {
    reached: Notify,
    resume: Notify,
}

fn descriptor() -> Value {
    json!({
        "name":NAME,"delivery":["push","poll"],
        "inputSchema":{"type":"object","required":["job"],"additionalProperties":false,"properties":{
            "job":{"type":"string","minLength":1,"x-mcp-header":"Job"},
            "filter":{"type":"object","properties":{
                "region":{"type":"string","x-mcp-header":"Region"},
                "open":{"type":"boolean","x-mcp-header":"Open"},
                "n":{"type":"integer","x-mcp-header":"Limit"}
            }}
        }},
        "payloadSchema":{"type":"object","required":["state"],"properties":{"state":{"type":"string","enum":["ready"]}}}
    })
}

fn catalog(mode: Mode, lists: usize) -> Value {
    let mut entry = descriptor();
    if mode == Mode::Rotate && lists > 1 {
        entry["inputSchema"]["properties"]["job"]["x-mcp-header"] = json!("New-Job");
    }
    if mode == Mode::Unsupported {
        entry["payloadSchema"]["properties"]["state"]["pattern"] = json!(SECRET);
    }
    let mut rows = vec![entry];
    if mode == Mode::Duplicate {
        let mut hidden = descriptor();
        hidden["delivery"] = json!(["push"]);
        hidden["annotations"] = json!({"audience":["user"]});
        rows.push(hidden);
    }
    json!({"resultType":"complete","events":rows})
}

fn result() -> Value {
    json!({"resultType":"complete","events":[
        {"eventId":"id-1","name":NAME,"timestamp":"2026-11-10T00:00:00Z","data":{"state":"ready"},"_meta":{"internal":SECRET}},
        {"eventId":"id-2","name":NAME,"timestamp":"2026-11-10T00:00:01Z","data":{"state":SECRET}},
        {"eventId":"id-3","name":"other","timestamp":"2026-11-10T00:00:02Z","data":{"state":"ready"}},
        {"eventId":"id-4","name":NAME,"timestamp":"2026-11-10T00:00:03Z","data":{"state":"ready"},"annotations":{"audience":["user"]}}
    ],"cursor":"next-checkpoint","hasMore":true,"truncated":true,"nextPollMs":87,"private":SECRET})
}

async fn endpoint(mode: Mode) -> (HttpMock, Arc<Gate>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let shutdown = CancellationToken::new();
    let gate = Arc::new(Gate::default());
    let task = tokio::spawn({
        let events = gate.clone();
        let shutdown = shutdown.clone();
        let requests = requests.clone();
        async move {
            let (mut lists, mut polls) = (0, 0);
            loop {
                let (mut stream, _) = tokio::select! {
                    _=shutdown.cancelled()=>break,
                    accept=listener.accept()=>accept.unwrap()
                };
                let Some(request) = read_http_request(&mut stream).await.unwrap() else {
                    continue;
                };
                requests.lock().unwrap().push(request.clone());
                let method = request.rpc_method().unwrap_or_default();
                let id = &request.body["id"];
                let (status, reply) = match method {
                    "events/list" => {
                        lists += 1;
                        (200, rpc_result(id, catalog(mode, lists)))
                    }
                    "events/poll" => {
                        polls += 1;
                        events.reached.notify_one();
                        if mode == Mode::Hold && polls == 1 {
                            tokio::select! {
                                _=shutdown.cancelled()=>break,
                                _=events.resume.notified()=>{}
                            }
                        }
                        if let Mode::Rejected(code) = mode {
                            (
                                code,
                                rpc_error(id, -32020, &format!("private error {SECRET} {CURSOR}")),
                            )
                        } else {
                            (200, rpc_result(id, result()))
                        }
                    }
                    _ => (200, modern_reply(id, method, &request.body["params"])),
                };
                let _ = write_http_response(
                    &mut stream,
                    status,
                    "Test",
                    &[("Content-Type", "application/json")],
                    reply.to_string().as_bytes(),
                )
                .await;
            }
        }
    });
    (
        HttpMock {
            addr,
            requests,
            shutdown,
            task,
        },
        gate,
    )
}

fn config(mock: &HttpMock) -> McpServerConfig {
    let mut config = mock.config("activity");
    config.protocol = Some(McpProtocol::Modern);
    config
        .headers
        .insert("Mcp-Param-Injection".into(), SECRET.into());
    config.headers.insert("Mcp-Name".into(), "wrong".into());
    config
}

fn input() -> Value {
    json!({"server":"activity","event":NAME,"arguments":{"job":SECRET,"filter":{"region":"日本","open":true,"n":4}},"cursor":CURSOR})
}

fn calls(mock: &HttpMock, method: &str) -> Vec<RecordedHttpRequest> {
    mock.recorded()
        .into_iter()
        .filter(|r| r.rpc_method() == Some(method))
        .collect()
}

#[tokio::test]
async fn poll_is_explicit_one_page_and_mirrors_only_checked_headers() {
    let temp = TempDir::new().unwrap();
    let (mock, _) = endpoint(Mode::Normal).await;
    let (manager, _) = connected_manager(config(&mock), SMALL_TIMEOUT).await;
    let tool = PollMcpEventsTool::new(manager.clone());
    assert_eq!(tool.name(), POLL_MCP_EVENTS_TOOL);
    assert_eq!(tool.definition().name, "poll_mcp_events");
    assert!(tool.is_read_only());
    assert_eq!(tool.permission_action(), Some(PermissionAction::Mcp));
    let (mut ctx, permissions) = allowing_context(&temp);
    ctx.agent_mode = AgentMode::Plan;
    assert!(calls(&mock, "events/list").is_empty());
    assert!(calls(&mock, "events/poll").is_empty());
    let output = tool.execute(input(), &ctx).await.unwrap();
    assert!(output.truncated);
    assert!(!output.content.contains(SECRET));
    assert!(!output.content.contains(CURSOR));
    let data: Value = serde_json::from_str(&output.content).unwrap();
    assert_eq!(
        data["events"],
        json!([{"eventId":"id-1","name":NAME,"timestamp":"2026-11-10T00:00:00Z","data":{"state":"ready"}}])
    );
    assert!(data["notice"].as_str().unwrap().contains("untrusted"));
    assert_eq!(data["truncated"], true);
    assert_eq!(data["cursor"], "next-checkpoint");
    assert_eq!(data["hasMore"], true);
    assert_eq!(data["nextPollMs"], 87);
    let approvals = permissions.recorded();
    assert_eq!(approvals.len(), 2);
    assert_eq!(approvals[0].target, "mcp events: activity");
    assert!(approvals[1]
        .target
        .starts_with("mcp poll: activity:job.finished:"));
    for review in approvals {
        assert_eq!(review.action, PermissionAction::Mcp);
        let display = format!("{} {:?}", review.target, review.description);
        for private in [SECRET, CURSOR, "日本"] {
            assert!(!display.contains(private));
        }
    }
    assert_eq!(calls(&mock, "events/list").len(), 2);
    let polls = calls(&mock, "events/poll");
    assert_eq!(polls.len(), 1);
    let req = &polls[0];
    assert_eq!(req.header("Mcp-Name"), Some(NAME));
    assert_eq!(req.header("Mcp-Method"), Some("events/poll"));
    assert_eq!(req.header("Mcp-Protocol-Version"), Some("2026-07-28"));
    assert_eq!(req.header("Mcp-Param-Job"), Some(SECRET));
    assert_eq!(req.header("Mcp-Param-Open"), Some("true"));
    assert_eq!(req.header("Mcp-Param-Limit"), Some("4"));
    assert_eq!(req.header("Mcp-Param-Region"), Some("=?base64?5pel5pys?="));
    assert_eq!(req.header("Mcp-Param-Injection"), None);
    assert_eq!(req.header("Mcp-Session-Id"), None);
    let params = &req.body["params"];
    assert_eq!(params["arguments"], input()["arguments"]);
    assert_eq!(params["name"], NAME);
    assert_eq!(params["cursor"], CURSOR);
    assert_eq!(params["maxAgeMs"], 3_600_000);
    assert!(
        params["_meta"]["io.modelcontextprotocol/clientCapabilities"]["extensions"]
            ["io.modelcontextprotocol/events"]
            .is_object()
    );
    assert!(calls(&mock, "events/stream").is_empty());
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn approval_binding_changes_on_arguments_cursor_age_and_reconnection() {
    let temp = TempDir::new().unwrap();
    let (mock, _) = endpoint(Mode::Normal).await;
    let (manager, _) = connected_manager(config(&mock), SMALL_TIMEOUT).await;
    let tool = PollMcpEventsTool::new(manager.clone());
    let (ctx, permissions) = allowing_context(&temp);
    let mut targets = Vec::new();
    for i in 0..6 {
        let mut args = input();
        match i {
            2 => args["arguments"]["job"] = json!("another-private-value"),
            3 => args["cursor"] = json!("other-private-checkpoint"),
            4 => args["maxAgeMs"] = json!(30),
            5 => {
                assert!(manager.disconnect("activity").await);
                manager.connect(&config(&mock)).await.unwrap();
            }
            _ => {}
        }
        tool.execute(args, &ctx).await.unwrap();
        let review = permissions.recorded().pop().unwrap();
        let display = format!("{} {:?}", review.target, review.description);
        assert!(
            !display.contains("another-private-value")
                && !display.contains("other-private-checkpoint")
        );
        targets.push(review.target);
    }
    assert_eq!(targets[0], targets[1]);
    assert_eq!(
        targets
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        5
    );
    let polls = calls(&mock, "events/poll");
    assert_eq!(polls.len(), 6);
    assert_eq!(polls[4].body["params"]["maxAgeMs"], 30);
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn no_arguments_start_from_now_and_only_modern_poll_descriptors_are_eligible() {
    let temp = TempDir::new().unwrap();
    let mut config = stdio_config("activity", "modern", None);
    config.protocol = Some(McpProtocol::Modern);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let tool = PollMcpEventsTool::new(manager.clone());
    let (ctx, permissions) = allowing_context(&temp);
    let args = json!({"server":"activity","event":"skip"});
    let output = tool.execute(args.clone(), &ctx).await.unwrap();
    let page: Value = serde_json::from_str(&output.content).unwrap();
    assert_eq!(page["events"], json!([]));
    assert_eq!(page.get("cursor"), Some(&Value::Null));
    assert!(!output.truncated);
    for name in ["issue.closed", "malformed", "unknown"] {
        assert!(tool
            .execute(json!({"server":"activity","event":name}), &ctx)
            .await
            .is_err());
    }
    assert_eq!(permissions.recorded().len(), 5);
    manager.shutdown().await;
    let (manager, _) =
        connected_manager(stdio_config("activity", "normal", None), SMALL_TIMEOUT).await;
    assert!(!manager.supports_events());
    assert!(PollMcpEventsTool::new(manager.clone())
        .execute(args, &ctx)
        .await
        .is_err());
    manager.shutdown().await;
}

#[tokio::test]
async fn malformed_requests_untrusted_schemas_and_explicit_denials_cannot_poll() {
    let temp = TempDir::new().unwrap();
    let (mock, _) = endpoint(Mode::Normal).await;
    let (manager, _) = connected_manager(config(&mock), SMALL_TIMEOUT).await;
    let tool = PollMcpEventsTool::new(manager.clone());
    let (ctx, permissions) = allowing_context(&temp);
    for (key, value) in [
        ("server", json!(" activity ")),
        ("event", json!("bad\nname")),
        ("event", json!(" ")),
        ("cursor", json!(7)),
        ("cursor", json!("x".repeat(1025))),
        ("cursor", json!("\n")),
        ("arguments", json!(null)),
        ("arguments", json!([SECRET])),
        ("arguments", json!({"job":"x".repeat(16*1024)})),
        ("maxAgeMs", json!(-1)),
        ("maxAgeMs", json!(3_600_001)),
        ("maxAgeMs", Value::Null),
        ("_meta", json!({SECRET:true})),
    ] {
        let mut args = input();
        args[key] = value;
        let error = tool.execute(args, &ctx).await.unwrap_err();
        assert!(
            matches!(error, ToolError::InvalidArguments(_)),
            "{key}: {error}"
        );
        assert!(!error.to_string().contains(SECRET));
    }
    assert!(matches!(
        tool.execute(
            json!({"server":"activity","event":NAME,"maxAgeMs":10}),
            &ctx
        )
        .await,
        Err(ToolError::InvalidArguments(_))
    ));
    assert!(permissions.recorded().is_empty());
    permissions.set_decision(PermissionDecision::Deny);
    assert!(matches!(
        tool.execute(input(), &ctx).await,
        Err(ToolError::PermissionDenied { .. })
    ));
    assert!(calls(&mock, "events/list").is_empty());
    permissions.set_decision(PermissionDecision::Allow);
    for arguments in [
        json!({}),
        json!({"job":42}),
        json!({"job":"","extra":SECRET}),
        json!({"job":SECRET,"filter":{"open":"true"}}),
        json!({"job":SECRET,"filter":{"n":9007199254740992i64}}),
        json!({"job":SECRET,"filter":{"region":"界".repeat(5000)}}),
    ] {
        let mut args = input();
        args["arguments"] = arguments;
        let error = tool.execute(args, &ctx).await.unwrap_err();
        assert!(matches!(error, ToolError::InvalidArguments(_)));
        assert!(!error.to_string().contains(SECRET));
    }
    assert!(permissions
        .recorded()
        .iter()
        .all(|r| r.target == "mcp events: activity"));
    let engine = PermissionEngine::new(
        EventBus::default(),
        vec![
            permission_rule(
                PermissionAction::Mcp,
                "mcp events: activity",
                PermissionEffect::Allow,
            ),
            permission_rule(PermissionAction::Mcp, "mcp poll:*", PermissionEffect::Deny),
        ],
        PermissionMode::NonInteractive,
    )
    .unwrap();
    let denied = tool_context(&temp, Arc::new(engine), CancellationToken::new());
    let error = tool.execute(input(), &denied).await.unwrap_err();
    assert!(
        matches!(error,ToolError::PermissionDenied{target,..} if target.starts_with("mcp poll:") && !target.contains(SECRET))
    );
    assert!(calls(&mock, "events/poll").is_empty());
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn changed_hidden_or_incomplete_catalog_cannot_authorize_a_poll() {
    let temp = TempDir::new().unwrap();
    for mode in [Mode::Rotate, Mode::Duplicate, Mode::Unsupported] {
        let (mock, _) = endpoint(mode).await;
        let (manager, _) = connected_manager(config(&mock), SMALL_TIMEOUT).await;
        let (ctx, permissions) = allowing_context(&temp);
        let error = PollMcpEventsTool::new(manager.clone())
            .execute(input(), &ctx)
            .await
            .unwrap_err();
        assert!(!error.to_string().contains(SECRET));
        if mode == Mode::Unsupported {
            assert!(matches!(error, ToolError::Unsupported(_)));
        }
        if mode == Mode::Rotate {
            assert!(error.to_string().contains("changed"));
        }
        let expected = if mode == Mode::Rotate { 2 } else { 1 };
        assert_eq!(permissions.recorded().len(), expected);
        assert_eq!(calls(&mock, "events/list").len(), expected);
        assert!(calls(&mock, "events/poll").is_empty());
        manager.shutdown().await;
        mock.stop().await;
    }
    let mut config = stdio_config("activity", "event_pages", None);
    config.protocol = Some(McpProtocol::Modern);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let (ctx, permissions) = allowing_context(&temp);
    let error = PollMcpEventsTool::new(manager.clone())
        .execute(json!({"server":"activity","event":"page-0"}), &ctx)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("incomplete"));
    assert_eq!(permissions.recorded().len(), 1);
    manager.shutdown().await;
}

#[tokio::test]
async fn header_mismatch_auth_http_and_rpc_errors_are_redacted_without_replay() {
    let temp = TempDir::new().unwrap();
    for code in [400, 401, 404, 429, 503, 200] {
        let (mock, _) = endpoint(Mode::Rejected(code)).await;
        let (manager, _) = connected_manager(config(&mock), SMALL_TIMEOUT).await;
        let (ctx, permissions) = allowing_context(&temp);
        let error = PollMcpEventsTool::new(manager.clone())
            .execute(input(), &ctx)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            !error.contains(SECRET) && !error.contains(CURSOR) && !error.contains("private error")
        );
        assert_eq!(permissions.recorded().len(), 2);
        assert_eq!(calls(&mock, "events/list").len(), 2);
        assert_eq!(calls(&mock, "events/poll").len(), 1, "status {code}");
        assert_eq!(calls(&mock, "server/discover").len(), 1);
        assert!(calls(&mock, "initialize").is_empty());
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[async_trait]
impl PermissionRequester for Gate {
    async fn request(&self, r: PermissionRequest) -> Result<PermissionDecision, PermissionError> {
        assert_eq!(r.action, PermissionAction::Mcp);
        if r.target.starts_with("mcp poll:") {
            self.reached.notify_one();
            self.resume.notified().await;
        }
        Ok(PermissionDecision::Allow)
    }
}

#[tokio::test]
async fn cancellation_or_reconnect_during_poll_review_never_uses_the_grant() {
    let temp = TempDir::new().unwrap();
    for cancel in [true, false] {
        let (mock, _) = endpoint(Mode::Normal).await;
        let (manager, _) = connected_manager(config(&mock), SMALL_TIMEOUT).await;
        let tool = PollMcpEventsTool::new(manager.clone());
        let gate = Arc::new(Gate::default());
        let token = CancellationToken::new();
        let ctx = tool_context(&temp, gate.clone(), token.clone());
        let run = tokio::spawn(async move { tool.execute(input(), &ctx).await });
        tokio::time::timeout(SMALL_TIMEOUT, gate.reached.notified())
            .await
            .unwrap();
        if cancel {
            token.cancel();
        } else {
            assert!(manager.disconnect("activity").await);
            manager.connect(&config(&mock)).await.unwrap();
            gate.resume.notify_one();
        }
        let outcome = tokio::time::timeout(SMALL_TIMEOUT, run)
            .await
            .unwrap()
            .unwrap();
        if cancel {
            assert!(matches!(outcome, Err(ToolError::Cancelled)));
        } else {
            assert!(
                matches!(outcome,Err(ToolError::Other(message)) if message.contains("changed"))
            );
        }
        assert_eq!(calls(&mock, "events/list").len(), 1);
        assert!(calls(&mock, "events/poll").is_empty());
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn cancelled_and_timed_out_pages_leave_the_connection_usable_without_auto_retry() {
    let temp = TempDir::new().unwrap();
    for cancel in [true, false] {
        let (mock, gate) = endpoint(Mode::Hold).await;
        let mut config = config(&mock);
        if !cancel {
            config.timeout.catalog = McpTimeout::from_millis(700);
        }
        let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
        let tool = PollMcpEventsTool::new(manager.clone());
        let (ctx, _) = allowing_context(&temp);
        let token = ctx.cancel.clone();
        let run = tokio::spawn(async move { tool.execute(input(), &ctx).await });
        tokio::time::timeout(SMALL_TIMEOUT, gate.reached.notified())
            .await
            .unwrap();
        if cancel {
            token.cancel();
        }
        let outcome = tokio::time::timeout(SMALL_TIMEOUT, run)
            .await
            .unwrap()
            .unwrap();
        if cancel {
            assert!(matches!(outcome, Err(ToolError::Cancelled)));
        } else {
            assert!(matches!(outcome, Err(ToolError::Timeout(_))));
        }
        assert_eq!(calls(&mock, "events/poll").len(), 1);
        gate.resume.notify_one();
        let (ctx, _) = allowing_context(&temp);
        let output = PollMcpEventsTool::new(manager.clone())
            .execute(input(), &ctx)
            .await
            .unwrap();
        assert!(output.content.contains("next-checkpoint"));
        assert_eq!(calls(&mock, "events/poll").len(), 2);
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn stdio_cancellation_targets_only_the_sent_poll_and_ignores_late_data() {
    use tokio::io::{AsyncBufReadExt, BufReader, Lines};

    async fn read(wire: &mut Lines<BufReader<TcpStream>>) -> Value {
        let line = tokio::time::timeout(SMALL_TIMEOUT, wire.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        serde_json::from_str(&line).unwrap()
    }

    let temp = TempDir::new().unwrap();
    let (listener, address) = start_lifeline().await;
    let mut config = stdio_config("activity", "cancel_modern", None);
    config.protocol = Some(McpProtocol::Modern);
    config.env.insert(MOCK_LIFELINE_ENV.to_owned(), address);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let mut wire = BufReader::new(accept_lifeline(listener).await).lines();
    let (ctx, _) = allowing_context(&temp);
    let cancel = ctx.cancel.clone();
    let tool = PollMcpEventsTool::new(manager.clone());
    let run = tokio::spawn(async move {
        tool.execute(
            json!({"server":"activity","event":"skip","arguments":{"hold":true,"private":SECRET}}),
            &ctx,
        )
        .await
    });
    let held = read(&mut wire).await;
    assert_eq!(held["method"], "events/poll");
    cancel.cancel();
    assert!(matches!(run.await.unwrap(), Err(ToolError::Cancelled)));
    let notice = read(&mut wire).await;
    assert_eq!(
        notice,
        json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":held["id"]}})
    );
    let (ctx, _) = allowing_context(&temp);
    let output = PollMcpEventsTool::new(manager.clone())
        .execute(json!({"server":"activity","event":"skip"}), &ctx)
        .await
        .unwrap();
    assert!(!output.content.contains("late"));
    let next = read(&mut wire).await;
    assert_eq!(next["method"], "events/poll");
    assert_ne!(next["id"], held["id"]);
    manager.shutdown().await;
    assert!(tokio::time::timeout(SMALL_TIMEOUT, wire.next_line())
        .await
        .unwrap()
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn a_reconnected_server_cannot_supply_or_receive_a_previous_polls_result() {
    let temp = TempDir::new().unwrap();
    let (first, gate) = endpoint(Mode::Hold).await;
    let (second, _) = endpoint(Mode::Normal).await;
    let (manager, _) = connected_manager(config(&first), SMALL_TIMEOUT).await;
    let tool = PollMcpEventsTool::new(manager.clone());
    let (ctx, _) = allowing_context(&temp);
    let run = tokio::spawn(async move { tool.execute(input(), &ctx).await });
    tokio::time::timeout(SMALL_TIMEOUT, gate.reached.notified())
        .await
        .unwrap();
    assert!(manager.disconnect("activity").await);
    manager.connect(&config(&second)).await.unwrap();
    gate.resume.notify_one();
    let outcome = tokio::time::timeout(SMALL_TIMEOUT, run)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(outcome,Err(ToolError::Other(message)) if message.contains("changed") && !message.contains("next-checkpoint"))
    );
    assert_eq!(calls(&first, "events/poll").len(), 1);
    assert!(calls(&second, "events/list").is_empty());
    assert!(calls(&second, "events/poll").is_empty());
    manager.shutdown().await;
    first.stop().await;
    second.stop().await;
}
