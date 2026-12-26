use super::*;
use opencode_integrations::mcp::{ListMcpEventsTool, McpProtocol};
use tokio::sync::Notify;

#[derive(Default)]
struct Review {
    asked: Notify,
    ready: Notify,
}
#[async_trait]
impl PermissionRequester for Review {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        assert_eq!(request.action, PermissionAction::Mcp);
        assert_eq!(request.target, "mcp events: activity");
        self.asked.notify_one();
        self.ready.notified().await;
        Ok(PermissionDecision::Allow)
    }
}

#[tokio::test]
async fn approval_for_an_event_catalog_does_not_follow_a_reconnected_server() {
    let temp = TempDir::new().unwrap();
    let first = HttpMock::stateless(None).await;
    let second = HttpMock::stateless(None).await;
    let mut config = first.config("activity");
    config.protocol = Some(McpProtocol::Modern);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let tool = ListMcpEventsTool::new(manager.clone());
    let review = Arc::new(Review::default());
    let ctx = tool_context(&temp, review.clone(), CancellationToken::new());
    let run = tokio::spawn(async move { tool.execute(json!({"server":"activity"}), &ctx).await });
    tokio::time::timeout(SMALL_TIMEOUT, review.asked.notified())
        .await
        .unwrap();
    assert!(manager.disconnect("activity").await);
    let mut next = second.config("activity");
    next.protocol = Some(McpProtocol::Modern);
    manager.connect(&next).await.unwrap();
    review.ready.notify_one();
    let result = run.await.unwrap();
    assert!(matches!(result,Err(ToolError::Other(reason)) if reason.contains("changed")));
    for mock in [&first, &second] {
        assert!(mock
            .recorded()
            .iter()
            .all(|r| r.rpc_method() != Some("events/list")));
    }
    let (ctx, _) = allowing_context(&temp);
    let output = ListMcpEventsTool::new(manager.clone())
        .execute(json!({"server":"activity"}), &ctx)
        .await
        .unwrap();
    assert!(output.content.contains("issue.closed"));
    assert_eq!(
        second
            .recorded()
            .iter()
            .filter(|r| r.rpc_method() == Some("events/list"))
            .count(),
        2
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn cancelled_reviews_cannot_start_event_discovery() {
    let temp = TempDir::new().unwrap();
    let mock = HttpMock::stateless(None).await;
    let mut config = mock.config("activity");
    config.protocol = Some(McpProtocol::Modern);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let tool = ListMcpEventsTool::new(manager.clone());
    let (ctx, permissions) = allowing_context(&temp);
    ctx.cancel.cancel();
    let input = json!({"server":"activity"});
    assert!(matches!(
        tool.execute(input.clone(), &ctx).await,
        Err(ToolError::Cancelled)
    ));
    assert!(permissions.recorded().is_empty());
    let review = Arc::new(Review::default());
    let token = CancellationToken::new();
    let ctx = tool_context(&temp, review.clone(), token.clone());
    let run = tokio::spawn(async move { tool.execute(input, &ctx).await });
    tokio::time::timeout(SMALL_TIMEOUT, review.asked.notified())
        .await
        .unwrap();
    token.cancel();
    review.ready.notify_one();
    assert!(matches!(run.await.unwrap(), Err(ToolError::Cancelled)));
    assert!(mock
        .recorded()
        .iter()
        .all(|r| r.rpc_method() != Some("events/list")));
    manager.shutdown().await;
}

pub(super) fn add_event_cases(events: &mut Value) {
    let mut rows = Vec::new();
    for (name, extra) in [
        ("private", json!({"annotations":{"audience":["user"]}})),
        ("app", json!({"_meta":{"ui":{"visibility":["app"]}}})),
        ("not-an-object", json!({"inputSchema":{"type":"array"}})),
        (
            "malformed-data",
            json!({"payloadSchema":{"required":"message"}}),
        ),
        (
            "malformed-args",
            json!({"inputSchema":{"type":"object","properties":[]}}),
        ),
        (
            "bad-route",
            json!({"inputSchema":{"oneOf":[{"properties":{"id":{"type":"string","x-mcp-header":"Id"}}}]}}),
        ),
        ("bad-mode", json!({"delivery":["push",4]})),
        ("bad-title", json!({"title":true})),
        ("bad-title-poll", json!({"delivery":["poll"],"title":null})),
        (
            "private-poll",
            json!({"delivery":["poll"],"annotations":{"audience":["user"]}}),
        ),
        ("bad-poll", json!({"delivery":["poll",null]})),
        ("future", json!({"delivery":["untrusted-future-mode"]})),
        ("empty", json!({"delivery":[]})),
        ("cross-mode", json!({"delivery":["push"]})),
        ("cross-mode", json!({"delivery":["poll"]})),
        ("hidden-dupe", json!({"delivery":["poll"]})),
        (
            "hidden-dupe",
            json!({"delivery":["webhook"],"_meta":{"ui":{"visibility":["app"]}}}),
        ),
        (
            "mixed",
            json!({"delivery":["poll","untrusted-future-mode","poll","webhook"],"title":"  Event title  "}),
        ),
        (
            "hook",
            json!({"delivery":["webhook"],"title":"界".repeat(1030)}),
        ),
        ("bad-name ", json!({})),
        ("dupe", json!({})),
        ("dupe", json!({"description":"different"})),
        (
            "routed",
            json!({"inputSchema":{"properties":{"region":{"type":"string","x-mcp-header":"Region"}},"examples":[{"x-mcp-header":"literal"}]}}),
        ),
    ] {
        let mut row = json!({"name":name,"delivery":["push"],"inputSchema":{},"payloadSchema":{"type":"object"}});
        row.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        rows.push(row);
    }
    events.as_array_mut().unwrap().extend(rows);
}

#[tokio::test]
async fn push_catalog_preserves_valid_siblings_and_skips_private_ambiguous_or_unreachable_schemas()
{
    let temp = TempDir::new().unwrap();
    let mut config = stdio_config("activity", "event_shapes", None);
    config.protocol = Some(McpProtocol::Modern);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let tool = ListMcpEventsTool::new(manager.clone());
    let (ctx, permissions) = allowing_context(&temp);
    let output = tool
        .execute(json!({"server":"activity"}), &ctx)
        .await
        .unwrap();
    let result: Value = serde_json::from_str(&output.content).unwrap();
    let events = result["events"].as_array().unwrap();
    assert_eq!(
        events
            .iter()
            .map(|e| e["event"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["issue.opened", "routed", "issue.closed"]
    );
    assert_eq!(
        events[1]["args"]["properties"]["region"]["x-mcp-header"],
        "Region"
    );
    assert_eq!(permissions.recorded().len(), 1);
    manager.shutdown().await;
}

#[tokio::test]
async fn explicit_delivery_preserves_exact_approval_and_only_known_unique_modes() {
    let temp = TempDir::new().unwrap();
    let mut config = stdio_config("activity", "event_shapes", None);
    config.protocol = Some(McpProtocol::Modern);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let tool = ListMcpEventsTool::new(manager.clone());
    let schema = tool.definition().parameters;
    assert_eq!(
        schema["properties"]["delivery"]["enum"],
        json!(["push", "poll", "all"])
    );
    assert_eq!(schema["properties"]["delivery"]["default"], "push");
    let (ctx, permissions) = allowing_context(&temp);
    for (delivery, names) in [
        ("push", vec!["issue.opened", "routed", "issue.closed"]),
        ("poll", vec!["issue.opened", "skip", "mixed"]),
        (
            "all",
            vec![
                "issue.opened",
                "skip",
                "mixed",
                "hook",
                "routed",
                "issue.closed",
            ],
        ),
    ] {
        let output = tool
            .execute(json!({"server":"activity","delivery":delivery}), &ctx)
            .await
            .unwrap();
        assert!(!output.truncated);
        assert!(!output.content.contains("untrusted-future-mode"));
        let result: Value = serde_json::from_str(&output.content).unwrap();
        let events = result["events"].as_array().unwrap();
        assert_eq!(
            events
                .iter()
                .map(|e| e["event"].as_str().unwrap())
                .collect::<Vec<_>>(),
            names
        );
        assert_eq!(events[0]["delivery"], json!(["poll", "push"]));
        assert_eq!(events[0]["description"], "new issue");
        assert!(events[0].get("title").is_none());
        if delivery != "push" {
            assert_eq!(events[2]["delivery"], json!(["poll", "webhook"]));
            assert_eq!(events[2]["title"], "Event title");
        }
        if delivery == "all" {
            assert_eq!(events[3]["title"], format!("{}…", "界".repeat(1023)));
        }
    }
    let approvals = permissions.recorded();
    assert_eq!(approvals.len(), 3);
    assert!(approvals
        .iter()
        .all(|request| request.action == PermissionAction::Mcp
            && request.target == "mcp events: activity"));
    manager.shutdown().await;
}

#[tokio::test]
async fn invalid_or_denied_delivery_cannot_trigger_network_or_subscriptions() {
    let temp = TempDir::new().unwrap();
    let mock = HttpMock::stateless(None).await;
    let mut config = mock.config("activity");
    config.protocol = Some(McpProtocol::Modern);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let tool = ListMcpEventsTool::new(manager.clone());
    let (ctx, permissions) = allowing_context(&temp);
    for delivery in [
        json!("webhook"),
        json!("POLL"),
        json!(" poll "),
        json!(null),
        json!(["poll"]),
        json!({"poll": null}),
    ] {
        assert!(matches!(
            tool.execute(json!({"server":"activity","delivery":delivery}), &ctx)
                .await,
            Err(ToolError::InvalidArguments(_))
        ));
    }
    assert!(permissions.recorded().is_empty());
    permissions.set_decision(PermissionDecision::Deny);
    assert!(matches!(
        tool.execute(json!({"server":"activity","delivery":"poll"}), &ctx)
            .await,
        Err(ToolError::PermissionDenied { .. })
    ));
    assert!(!mock
        .recorded()
        .iter()
        .any(|r| r.rpc_method().is_some_and(|m| m.starts_with("events/"))));
    manager.shutdown().await;
}

#[tokio::test]
async fn event_catalog_page_bound_signals_incomplete_discovery() {
    let temp = TempDir::new().unwrap();
    let mut config = stdio_config("activity", "event_pages", None);
    config.protocol = Some(McpProtocol::Modern);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let (ctx, _) = allowing_context(&temp);
    let output = ListMcpEventsTool::new(manager.clone())
        .execute(json!({"server":"activity","delivery":"poll"}), &ctx)
        .await
        .unwrap();
    let result: Value = serde_json::from_str(&output.content).unwrap();
    assert!(output.truncated);
    assert_eq!(result["truncated"], true);
    assert_eq!(result["events"].as_array().unwrap().len(), 8);
    manager.shutdown().await;
}

#[tokio::test]
async fn hidden_or_invalid_event_catalog_pages_fail_closed() {
    let temp = TempDir::new().unwrap();
    for mode in ["event_hidden", "event_bad_cursor"] {
        let mut config = stdio_config("activity", mode, None);
        config.protocol = Some(McpProtocol::Modern);
        let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
        let (ctx, _) = allowing_context(&temp);
        let error = ListMcpEventsTool::new(manager.clone())
            .execute(json!({"server":"activity","delivery":"all"}), &ctx)
            .await
            .unwrap_err();
        assert!(
            matches!(error,ToolError::Other(reason) if reason.contains("catalog page") && !reason.contains("private"))
        );
        manager.shutdown().await;
    }
}
