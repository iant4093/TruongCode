//! Only a complete, matching modern HTTP preflight rejection can trigger
//! a lookup of an updated tool definition.
use super::*;
use opencode_integrations::mcp::McpProtocol;

const PRIVATE: &str = "private-routing-marker";
type Reply = (u16, &'static str, String);

async fn endpoint(
    reply: impl Fn(&RecordedHttpRequest, usize, usize) -> Option<Reply> + Send + 'static,
) -> HttpMock {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let shutdown = CancellationToken::new();
    let task = tokio::spawn({
        let requests = requests.clone();
        let shutdown = shutdown.clone();
        async move {
            let (mut lists, mut calls) = (0, 0);
            loop {
                let (mut stream, _) = tokio::select! {
                    _=shutdown.cancelled()=>break,
                    accepted=listener.accept()=>accepted.unwrap(),
                };
                let Some(request) = read_http_request(&mut stream).await.unwrap() else {
                    continue;
                };
                let method = request.rpc_method().unwrap_or_default();
                match method {
                    "tools/list" => lists += 1,
                    "tools/call" => calls += 1,
                    _ => {}
                }
                let (status, mime, body) = reply(&request, lists, calls).unwrap_or_else(|| {
                    (
                        200,
                        "application/json",
                        modern_reply(&request.body["id"], method, &request.body["params"])
                            .to_string(),
                    )
                });
                requests.lock().unwrap().push(request);
                let _ = write_http_response(
                    &mut stream,
                    status,
                    "Test",
                    &[("Content-Type", mime)],
                    body.as_bytes(),
                )
                .await;
            }
        }
    });
    HttpMock {
        addr,
        requests,
        shutdown,
        task,
    }
}

async fn connect(mock: &HttpMock) -> McpManager {
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut config = mock.config("route");
    config.protocol = Some(McpProtocol::Modern);
    let info = manager.connect(&config).await.unwrap();
    assert_eq!(info.tool_count, 1);
    manager
}

fn rejection(id: &Value) -> Value {
    rpc_error(id, -32020, PRIVATE)
}

#[tokio::test]
async fn malformed_uncorrelated_and_non_http_rejections_never_refresh_or_repeat() {
    for variant in 0..13 {
        let mock = endpoint(move |request, _, _| {
            if request.rpc_method() != Some("tools/call") {
                return None;
            }
            let id = &request.body["id"];
            let mut value = rejection(id);
            let mut status = 400;
            let mut mime = "application/json";
            match variant {
                0 => value["id"] = json!(999999),
                1 => value["id"] = json!(id.to_string()),
                2 => value["id"] = Value::Null,
                3 => value["jsonrpc"] = json!("1.0"),
                4 => value["result"] = json!({}),
                5 => value = json!([value]),
                6 => value["error"]["code"] = json!(-32021),
                7 => value["method"] = json!("tools/call"),
                8 => mime = "text/event-stream",
                9 => status = 200,
                10 => return Some((400, mime, format!("{}{} ", value, " ".repeat(20_000)))),
                11 => {
                    return Some((
                        400,
                        mime,
                        value.to_string().replacen('{', r#"{"id":999,"#, 1),
                    ))
                }
                12 => {
                    return Some((
                        400,
                        mime,
                        value
                            .to_string()
                            .replacen("-32020", r#"-32603,"code":-32020"#, 1),
                    ))
                }
                _ => unreachable!(),
            }
            Some((status, mime, value.to_string()))
        })
        .await;
        let manager = connect(&mock).await;
        let tool = find_tool(&manager.tools(), "route_ping");
        let temp = TempDir::new().unwrap();
        let (ctx, permissions) = allowing_context(&temp);
        let error = tool.execute(json!({"count":4}), &ctx).await.unwrap_err();
        assert!(!format!("{error:?}").contains(PRIVATE), "variant {variant}");
        assert!(
            !error.to_string().contains("routing headers changed"),
            "variant {variant}"
        );
        assert_eq!(permissions.recorded().len(), 1);
        manager.shutdown().await;
        let requests = mock.recorded();
        assert_eq!(requests.len(), 3, "variant {variant}");
        assert_eq!(requests[2].rpc_method(), Some("tools/call"));
        mock.stop().await;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Change {
    Header,
    Semantics,
    Hidden,
    Duplicate,
    Identical,
    Unsent,
    Repeated,
    Metadata,
}

async fn changed_server(change: Change) -> HttpMock {
    endpoint(move |request, lists, calls| {
        let method = request.rpc_method()?;
        let id = &request.body["id"];
        if method == "tools/call" && (calls == 1 || change == Change::Repeated) {
            return Some((
                400,
                "application/json; charset=utf-8",
                rejection(id).to_string(),
            ));
        }
        if method != "tools/list" || lists == 1 {
            return None;
        }
        let mut page = modern_reply(id, method, &request.body["params"]);
        let tools = page["result"]["tools"].as_array_mut().unwrap();
        let entry = &mut tools[0];
        if change != Change::Identical {
            let field = if change == Change::Unsent {
                "omit"
            } else {
                "count"
            };
            entry["inputSchema"]["properties"][field]["x-mcp-header"] = json!("Units");
        }
        match change {
            Change::Semantics => entry["inputSchema"]["properties"]["count"]["maximum"] = json!(3),
            Change::Hidden => entry["_meta"] = json!({"ui":{"visibility":["app"]}}),
            Change::Metadata => entry["annotations"] = json!({"destructiveHint":true}),
            Change::Duplicate => {
                let duplicate = entry.clone();
                tools.push(duplicate);
            }
            _ => {}
        }
        Some((200, "application/json", page.to_string()))
    })
    .await
}

#[tokio::test]
async fn changed_routing_relists_and_approves_one_fresh_call_then_retires_the_previous_handle() {
    let mock = changed_server(Change::Header).await;
    let manager = connect(&mock).await;
    let old = find_tool(&manager.tools(), "route_ping");
    let generation = manager.tool_generation();
    let temp = TempDir::new().unwrap();
    let (ctx, permissions) = allowing_context(&temp);
    let args = json!({"count":4,"place":{"label":PRIVATE}});
    let output = old.execute(args.clone(), &ctx).await.unwrap();
    assert_eq!(output.content, "pong");
    assert_ne!(manager.tool_generation(), generation);
    let requests = mock.recorded();
    assert_eq!(requests.len(), 5);
    assert_eq!(requests[3].rpc_method(), Some("tools/list"));
    for i in [2, 4] {
        assert_eq!(requests[i].rpc_method(), Some("tools/call"));
        assert_eq!(requests[i].body["params"]["arguments"], args);
    }
    assert_ne!(requests[2].body["id"], requests[4].body["id"]);
    assert_ne!(
        requests[2].body["params"]["_meta"]["progressToken"],
        requests[4].body["params"]["_meta"]["progressToken"]
    );
    assert_eq!(requests[2].header("mcp-param-count"), Some("4"));
    assert_eq!(requests[4].header("mcp-param-count"), None);
    assert_eq!(requests[4].header("mcp-param-units"), Some("4"));
    assert!(old.execute(args.clone(), &ctx).await.is_err());
    assert_eq!(mock.recorded().len(), 5);
    let approvals = permissions.recorded();
    assert_eq!(approvals.len(), 2);
    assert_eq!(approvals[0].target, "route_ping");
    assert_eq!(approvals[1].target, "mcp header retry: route_ping");
    assert!(!format!("{approvals:?}").contains(PRIVATE));
    let fresh = find_tool(&manager.tools(), "route_ping");
    fresh.execute(args, &ctx).await.unwrap();
    assert_eq!(mock.recorded()[5].header("mcp-param-units"), Some("4"));
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn only_effective_header_changes_are_retryable_and_a_second_rejection_is_final() {
    for change in [
        Change::Semantics,
        Change::Hidden,
        Change::Duplicate,
        Change::Identical,
        Change::Unsent,
        Change::Repeated,
        Change::Metadata,
    ] {
        let mock = changed_server(change).await;
        let manager = connect(&mock).await;
        let tool = find_tool(&manager.tools(), "route_ping");
        let temp = TempDir::new().unwrap();
        let (ctx, permissions) = allowing_context(&temp);
        let error = tool.execute(json!({"count":4}), &ctx).await.unwrap_err();
        assert!(!format!("{error:?}").contains(PRIVATE));
        let requests = mock.recorded();
        let repeat = usize::from(change == Change::Repeated);
        assert_eq!(requests.len(), 4 + repeat);
        assert_eq!(requests[3].rpc_method(), Some("tools/list"));
        assert_eq!(permissions.recorded().len(), 1 + repeat);
        if matches!(change, Change::Hidden | Change::Duplicate) {
            assert!(manager.tools().is_empty());
        }
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[derive(Default)]
struct Gate {
    asked: tokio::sync::Notify,
    decide: tokio::sync::Notify,
}
#[async_trait]
impl PermissionRequester for Gate {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        if request.target == "route_ping" {
            return Ok(PermissionDecision::Allow);
        }
        assert_eq!(request.target, "mcp header retry: route_ping");
        assert_eq!(request.action, PermissionAction::Mcp);
        assert!(request.description.as_deref().unwrap().contains("headers"));
        assert!(!format!("{request:?}").contains(PRIVATE));
        self.asked.notify_one();
        self.decide.notified().await;
        Ok(PermissionDecision::Deny)
    }
}

#[tokio::test]
async fn denial_cancellation_and_disconnection_during_second_review_never_repeat_the_call() {
    for mode in ["deny", "cancel", "disconnect"] {
        let mock = changed_server(Change::Header).await;
        let manager = connect(&mock).await;
        let tool = find_tool(&manager.tools(), "route_ping");
        let temp = TempDir::new().unwrap();
        let gate = Arc::new(Gate::default());
        let token = CancellationToken::new();
        let ctx = tool_context(&temp, gate.clone(), token.clone());
        let run = tokio::spawn(async move {
            tool.execute(json!({"count":4,"place":{"label":PRIVATE}}), &ctx)
                .await
        });
        tokio::time::timeout(SMALL_TIMEOUT, gate.asked.notified())
            .await
            .unwrap();
        assert_eq!(mock.recorded().len(), 4);
        match mode {
            "deny" => gate.decide.notify_one(),
            "cancel" => token.cancel(),
            _ => assert!(manager.disconnect("route").await),
        }
        let error = tokio::time::timeout(SMALL_TIMEOUT, run)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        if mode == "cancel" {
            assert!(matches!(error, ToolError::Cancelled));
        }
        assert!(!format!("{error:?}").contains(PRIVATE));
        assert_eq!(mock.recorded().len(), 4);
        manager.shutdown().await;
        mock.stop().await;
    }
}
