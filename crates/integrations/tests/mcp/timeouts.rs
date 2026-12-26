//! A connection owns its timeouts. Updates, fallbacks and concurrent servers
//! must not borrow another connection's settings.

use super::*;
use opencode_integrations::mcp::McpTimeout;

#[tokio::test]
async fn startup_deadline_only_limits_the_slow_server() {
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut cfg = stdio_config("delayed", "slow_init", None);
    cfg.timeout.startup = McpTimeout::from_millis(250);
    cfg.timeout.catalog = McpTimeout::from_millis(3_000);
    let (slow, fast) = tokio::join!(manager.connect(&cfg), async {
        manager
            .connect(&stdio_config("other", "normal", None))
            .await
    });
    assert!(
        matches!(slow, Err(McpError::StartupTimeout { ref server, timeout })
        if server == "delayed" && timeout == Duration::from_millis(250)),
        "{slow:?}"
    );
    assert_eq!(fast.unwrap().name, "other");
    assert_eq!(manager.startup_timeout(), SMALL_TIMEOUT);
    assert!(manager
        .tools()
        .iter()
        .all(|tool| tool.name().starts_with("other_")));
    manager.shutdown().await;
}

#[tokio::test]
async fn catalog_deadline_includes_initial_tool_discovery_without_an_extra_handshake() {
    let mock = HttpMock::start(HttpMode::Delayed("tools/list")).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut cfg = mock.config("remote");
    cfg.timeout.catalog = McpTimeout::from_millis(125);
    let error = manager.connect(&cfg).await.unwrap_err();
    assert!(
        matches!(error, McpError::RequestTimeout { operation: "tools/list", timeout, .. }
        if timeout == Duration::from_millis(125)),
        "{error:?}"
    );
    assert!(manager.tools().is_empty());
    let requests = mock.recorded();
    for method in ["initialize", "tools/list"] {
        assert_eq!(
            requests
                .iter()
                .filter(|req| req.rpc_method() == Some(method))
                .count(),
            1
        );
    }
    // Reusing the same name creates a fresh connection. Do not carry over
    // the short budget, or use the execution timeout for discovery.
    cfg.timeout.catalog = McpTimeout::from_millis(3_000);
    cfg.timeout.execution = McpTimeout::from_millis(120);
    assert!(manager.connect(&cfg).await.unwrap().tool_count > 0);
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn optional_catalog_timeout_preserves_tools_and_limits_explicit_refresh() {
    let mock = HttpMock::start(HttpMode::Delayed("resources/list")).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut cfg = mock.config("remote");
    cfg.timeout.catalog = McpTimeout::from_millis(220);
    let info = manager.connect(&cfg).await.unwrap();
    assert!(info.tool_count > 0);
    assert_eq!(info.resource_count, 0);
    let error = manager.resource_catalog(Some("remote")).await.unwrap_err();
    assert!(
        matches!(error, McpError::RequestTimeout { ref server, operation:"resources/list", timeout }
        if server == "remote" && timeout == Duration::from_millis(220)),
        "{error:?}"
    );
    let catalog = manager.resource_catalog(None).await.unwrap();
    assert_eq!(catalog.errors.len(), 1);
    let error = &catalog.errors[0];
    assert_eq!(error.server, "remote");
    assert!(
        error.message.contains("resources/list") && error.message.contains("220ms"),
        "{}",
        error.message
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn prompt_and_resource_reads_use_the_connection_execution_budget() {
    let mock = HttpMock::start(HttpMode::Delayed("resources/read")).await;
    let manager = McpManager::with_timeouts(SMALL_TIMEOUT, SMALL_TIMEOUT);
    let mut remote = mock.config("remote");
    let mut local = extras_config("local", "extras");
    remote.timeout.execution = McpTimeout::from_millis(190);
    local.timeout.execution = McpTimeout::from_millis(130);
    let results = manager.connect_all(&[remote, local]).await;
    assert!(
        results.iter().all(McpServerOutcome::is_connected),
        "{results:?}"
    );
    let (read, prompt) = tokio::join!(manager.read_resource("remote", "file:///notes.md"), async {
        manager.get_prompt("local", "slow", &BTreeMap::new()).await
    });
    assert!(
        matches!(read,Err(McpError::RequestTimeout { ref server, operation:"resources/read", timeout })
        if server == "remote" && timeout == Duration::from_millis(190)),
        "{read:?}"
    );
    assert!(
        matches!(prompt,Err(McpError::RequestTimeout { ref server, operation:"prompts/get", timeout })
        if server == "local" && timeout == Duration::from_millis(130)),
        "{prompt:?}"
    );
    assert_eq!(manager.request_timeout(), SMALL_TIMEOUT);
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn execution_timeout_can_be_longer_than_the_manager_default() {
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let manager = McpManager::with_timeouts(SMALL_TIMEOUT, Duration::from_millis(100));
    let mut cfg = stdio_config("longer", "normal", None);
    cfg.timeout.execution = McpTimeout::from_millis(3_000);
    manager.connect(&cfg).await.unwrap();
    let tool = find_tool(&manager.tools(), "longer_slow");
    let output = tool.execute(json!({"ms":350}), &ctx).await.unwrap();
    assert!(output.content.contains("slow[longer]: done"));
    manager.shutdown().await;
}
