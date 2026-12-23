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
