//! Observe actual messages sent to the child, independently of the
//! client-side timeout or cancellation result.

use super::*;
use opencode_integrations::mcp::McpProtocol;
use tokio::io::{AsyncBufReadExt, BufReader, Lines};

async fn read(wire: &mut Lines<BufReader<TcpStream>>) -> Value {
    let line = tokio::time::timeout(SMALL_TIMEOUT, wire.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(&line).unwrap()
}

#[tokio::test]
async fn cancelling_a_fully_written_stdio_call_targets_its_id_and_keeps_the_next_call_alive() {
    let temp = TempDir::new().unwrap();
    for (protocol, mode, tool_name, expected) in [
        (
            McpProtocol::Legacy,
            "cancel_legacy",
            "probe_echo",
            "echo[probe]: ready",
        ),
        (McpProtocol::Modern, "cancel_modern", "probe_ping", "pong"),
    ] {
        let (listener, address) = start_lifeline().await;
        let mut cfg = stdio_config("probe", mode, None);
        cfg.env.insert(MOCK_LIFELINE_ENV.to_owned(), address);
        cfg.protocol = Some(protocol);
        let (manager, _) = connected_manager(cfg, SMALL_TIMEOUT).await;
        let mut wire = BufReader::new(accept_lifeline(listener).await).lines();
        let tool = find_tool(&manager.tools(), tool_name);
        let (ctx, _) = allowing_context(&temp);
        let cancel = ctx.cancel.clone();
        let pending = tokio::spawn({
            let tool = tool.clone();
            async move {
                tool.execute(json!({"hold":true,"text":"private"}), &ctx)
                    .await
            }
        });
        let held = read(&mut wire).await;
        assert_eq!(held["method"], "tools/call");
        let (next, _) = allowing_context(&temp);
        assert_eq!(
            tool.execute(json!({"text":"ready"}), &next)
                .await
                .unwrap()
                .content,
            expected
        );
        let ready = read(&mut wire).await;
        assert_eq!(ready["method"], "tools/call");
        assert_ne!(ready["id"], held["id"]);
        cancel.cancel();
        assert!(matches!(pending.await.unwrap(), Err(ToolError::Cancelled)));
        let notice = read(&mut wire).await;
        assert_eq!(
            notice,
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":held["id"]}})
        );
        assert_eq!(
            tool.execute(json!({"text":"ready"}), &next)
                .await
                .unwrap()
                .content,
            expected
        );
        let last = read(&mut wire).await;
        assert_eq!(last["method"], "tools/call");
        assert_ne!(last["id"], held["id"]);
        manager.shutdown().await;
        assert!(tokio::time::timeout(SMALL_TIMEOUT, wire.next_line())
            .await
            .unwrap()
            .unwrap()
            .is_none());
    }
}

#[tokio::test]
async fn timeout_and_dropped_waiters_notify_once_and_cancelled_before_approval_never_writes() {
    let temp = TempDir::new().unwrap();
    let (listener, address) = start_lifeline().await;
    let mut cfg = stdio_config("probe", "cancel_legacy", None);
    cfg.env.insert(MOCK_LIFELINE_ENV.to_owned(), address);
    let manager = McpManager::with_timeouts(SMALL_TIMEOUT, Duration::from_millis(700));
    manager.connect(&cfg).await.unwrap();
    let mut wire = BufReader::new(accept_lifeline(listener).await).lines();
    let tool = find_tool(&manager.tools(), "probe_echo");
    let (early, _) = allowing_context(&temp);
    early.cancel.cancel();
    assert!(matches!(
        tool.execute(json!({}), &early).await,
        Err(ToolError::Cancelled)
    ));
    for abort in [true, false] {
        let (ctx, _) = allowing_context(&temp);
        let job = tokio::spawn({
            let tool = tool.clone();
            async move { tool.execute(json!({"hold":true}), &ctx).await }
        });
        let sent = read(&mut wire).await;
        assert_eq!(sent["method"], "tools/call");
        assert_eq!(sent["params"]["arguments"]["hold"], true);
        if abort {
            job.abort();
            assert!(job.await.unwrap_err().is_cancelled());
        } else {
            assert!(matches!(job.await.unwrap(), Err(ToolError::Timeout(_))));
        }
        let notification = read(&mut wire).await;
        assert_eq!(
            notification,
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":sent["id"]}})
        );
    }
    manager.shutdown().await;
    assert!(tokio::time::timeout(SMALL_TIMEOUT, wire.next_line())
        .await
        .unwrap()
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn server_execution_budget_cancels_only_its_outstanding_request() {
    use opencode_integrations::mcp::McpTimeout;
    let temp = TempDir::new().unwrap();
    let (listener, address) = start_lifeline().await;
    let mut cfg = stdio_config("custom", "cancel_legacy", None);
    cfg.env.insert(MOCK_LIFELINE_ENV.to_owned(), address);
    cfg.timeout.execution = McpTimeout::from_millis(260);
    let manager = McpManager::with_timeouts(SMALL_TIMEOUT, SMALL_TIMEOUT);
    manager.connect(&cfg).await.unwrap();
    let mut wire = BufReader::new(accept_lifeline(listener).await).lines();
    let tool = find_tool(&manager.tools(), "custom_echo");
    let (ctx, _) = allowing_context(&temp);
    let error = tool.execute(json!({"hold":true}), &ctx).await.unwrap_err();
    assert!(
        matches!(error, ToolError::Timeout(ref message) if message.contains("260ms")),
        "{error:?}"
    );
    let sent = read(&mut wire).await;
    assert_eq!(sent["method"], "tools/call");
    assert_eq!(
        read(&mut wire).await,
        json!({
            "jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":sent["id"]}
        })
    );
    let (ctx, _) = allowing_context(&temp);
    let output = tool.execute(json!({"text":"fresh"}), &ctx).await.unwrap();
    assert!(output.content.contains("fresh"));
    let next = read(&mut wire).await;
    assert_eq!(next["method"], "tools/call");
    assert_ne!(next["id"], sent["id"]);
    manager.shutdown().await;
}
