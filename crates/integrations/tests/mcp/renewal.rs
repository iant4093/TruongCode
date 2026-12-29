//! Stateful HTTP can recycle a session id without retaining its routing.

use super::*;

const NOTES: &str = "file:///notes.md";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Change {
    Catalog,
    Schema,
    WithdrawTools,
    RpcRejection,
    Ambiguous,
    Identity,
    Instructions,
    Prompt,
    Resource,
    Broken,
    Paused,
    Startup,
}

impl Change {
    pub(super) fn expired(self) -> &'static str {
        match self {
            Self::Startup => "tools/list",
            Self::Prompt => "prompts/get",
            Self::Resource => "resources/read",
            _ => "tools/call",
        }
    }

    pub(super) fn apply(self, method: &str, result: &mut Value) {
        match (self, method) {
            (Self::Catalog | Self::Instructions | Self::Startup, "initialize") => {
                result["instructions"] = json!("Instructions for the new catalog.")
            }
            (Self::WithdrawTools, "initialize") => {
                result["capabilities"] = json!({"prompts":{},"resources":{}})
            }
            (Self::Identity, "initialize") => {
                result["serverInfo"]["name"] = json!("different service")
            }
            (Self::Catalog, "tools/list") => *result = json!({"tools":[live_tool("replaced")]}),
            (Self::Catalog, "prompts/list") => *result = json!({"prompts":[live_prompt("second")]}),
            (Self::Catalog, "resources/list") => {
                *result = json!({"resources":[{"uri":"file:///fresh.md","name":"fresh"}]})
            }
            (Self::Catalog, "resources/templates/list") => {
                *result = json!({"resourceTemplates":[]})
            }
            (Self::Schema, "tools/list") => {
                result["tools"][0]["inputSchema"]["properties"]["text"]["type"] = json!("number")
            }
            (Self::Ambiguous, "tools/list") => {
                let repeated = result["tools"][0].clone();
                result["tools"].as_array_mut().unwrap().push(repeated);
            }
            (Self::Prompt, "prompts/list") => {
                *result = json!({"prompts":[{"name":"review","arguments":[{"name":"document","required":true}]}]})
            }
            (Self::Resource, "resources/list") => {
                *result = json!({"resources":[{"uri":NOTES,"name":"Different file","mimeType":"image/png"}]})
            }
            (Self::Broken, "tools/list") => *result = json!({"tools":"PRIVATE_DIAGNOSTIC"}),
            _ => {}
        }
    }
}

fn count(mock: &HttpMock, method: &str) -> usize {
    mock.recorded()
        .iter()
        .filter(|row| row.rpc_method() == Some(method))
        .count()
}

fn args() -> BTreeMap<String, String> {
    BTreeMap::from([("topic".to_owned(), "PRIVATE_TOPIC".to_owned())])
}

#[tokio::test]
async fn expiry_installs_one_new_inventory_without_replaying_the_retired_tool() {
    let mock = HttpMock::start(HttpMode::Renewal(Change::Catalog)).await;
    let (manager, _) = connected_manager(mock.config("demo"), SMALL_TIMEOUT).await;
    let (owner, old) = manager
        .bound_prompts()
        .into_iter()
        .find(|(_, p)| p.name == "review")
        .unwrap();
    manager.subscribe_resource("demo", NOTES).await.unwrap();
    let mut changes = manager.subscribe_changes();
    let generation = manager.tool_generation();
    let tool = find_tool(&manager.tools(), "demo_echo");
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    for _ in 0..2 {
        let error = tool
            .execute(json!({"text":"PRIVATE_INPUT"}), &ctx)
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("PRIVATE"));
    }
    assert_eq!(count(&mock, "initialize"), 2);
    assert_eq!(count(&mock, "tools/call"), 1);
    assert_eq!(count(&mock, "tools/list"), 2);
    assert_eq!(manager.tool_generation(), generation + 1);
    assert_eq!(
        tool_names(&manager.tools()),
        BTreeSet::from(["demo_replaced".to_owned()])
    );
    assert_eq!(
        manager.instructions()[0].instructions,
        "Instructions for the new catalog."
    );
    let prompts = manager.bound_prompts();
    assert_eq!(prompts.len(), 1);
    assert_ne!(prompts[0].0, owner);
    assert_eq!(prompts[0].1.name, "second");
    assert!(manager
        .get_prompt_if_current(&old, owner, &args())
        .await
        .is_err());
    assert_eq!(count(&mock, "prompts/get"), 0);
    assert!(manager.subscriptions(None).is_empty());
    assert_eq!(manager.cached_resources(None)[0].uri, "file:///fresh.md");
    assert!(manager.cached_resource_templates(None).is_empty());
    let info = &manager.servers()[0];
    assert_eq!(
        (
            info.tool_count,
            info.prompt_count,
            info.resource_count,
            info.resource_template_count
        ),
        (1, 1, 1, 0)
    );
    for kind in [
        McpCatalogChangeKind::Tools,
        McpCatalogChangeKind::Prompts,
        McpCatalogChangeKind::Resources,
        McpCatalogChangeKind::Subscriptions,
    ] {
        assert_eq!(changes.try_recv().unwrap().kind, kind);
    }
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn expiry_never_replays_schema_name_owner_or_instruction_changes() {
    for change in [
        Change::Schema,
        Change::WithdrawTools,
        Change::RpcRejection,
        Change::Ambiguous,
        Change::Identity,
        Change::Instructions,
        Change::Broken,
    ] {
        let mock = HttpMock::start(HttpMode::Renewal(change)).await;
        let (manager, _) = connected_manager(mock.config("demo"), SMALL_TIMEOUT).await;
        let generation = manager.tool_generation();
        let old = find_tool(&manager.tools(), "demo_echo");
        let temp = TempDir::new().unwrap();
        let (ctx, _) = allowing_context(&temp);
        let error = old
            .execute(json!({"text":"PRIVATE_INPUT"}), &ctx)
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("PRIVATE"));
        assert_eq!(count(&mock, "tools/call"), 1, "{change:?}");
        assert_eq!(manager.tool_generation(), generation + 1, "{change:?}");
        match change {
            Change::WithdrawTools => {
                assert!(manager.tools().is_empty());
                assert!(!manager.prompts().is_empty());
                assert_eq!(count(&mock, "tools/list"), 1);
            }
            Change::Broken | Change::RpcRejection => {
                assert!(manager.servers().is_empty());
                assert!(manager.tools().is_empty());
                assert!(manager.prompts().is_empty());
                assert!(manager.instructions().is_empty());
            }
            Change::Ambiguous => assert!(!tool_names(&manager.tools()).contains("demo_echo")),
            Change::Schema => {
                let new = find_tool(&manager.tools(), "demo_echo");
                assert_eq!(
                    new.definition().parameters["properties"]["text"]["type"],
                    "number"
                );
                assert!(old.execute(json!({"text":"stale"}), &ctx).await.is_err());
                assert_eq!(count(&mock, "tools/call"), 1);
            }
            _ => assert!(tool_names(&manager.tools()).contains("demo_echo")),
        }
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn expiry_rechecks_prompt_signatures_resources_and_reviewed_commands() {
    for mode in [
        HttpMode::Renewal(Change::Prompt),
        HttpMode::Renewal(Change::Resource),
        HttpMode::SessionDropsResources,
        HttpMode::SessionExpiredPrompt,
    ] {
        let mock = HttpMock::start(mode).await;
        let (manager, _) = connected_manager(mock.config("demo"), SMALL_TIMEOUT).await;
        let (owner, old) = manager
            .bound_prompts()
            .into_iter()
            .find(|(_, p)| p.name == "review")
            .unwrap();
        if mode == HttpMode::SessionExpiredPrompt {
            assert!(manager
                .get_prompt_if_current(&old, owner, &args())
                .await
                .is_err());
            assert_eq!(count(&mock, "prompts/get"), 1);
            assert!(manager.prompts().contains(&old));
        } else if mode == HttpMode::Renewal(Change::Prompt) {
            assert!(manager.get_prompt("demo", "review", &args()).await.is_err());
            assert_eq!(count(&mock, "prompts/get"), 1);
            assert_eq!(manager.prompts()[0].arguments[0].name, "document");
        } else {
            assert!(manager.read_resource("demo", NOTES).await.is_err());
            assert_eq!(count(&mock, "resources/read"), 1);
            if mode == HttpMode::SessionDropsResources {
                assert!(manager.prompts().is_empty());
                assert!(manager.cached_resources(None).is_empty());
                assert!(manager.cached_resource_templates(None).is_empty());
                assert!(manager.instructions().is_empty());
                assert!(!manager.servers()[0].has_instructions);
            } else {
                assert_eq!(manager.cached_resources(None)[0].name, "Different file");
            }
        }
        assert_eq!(count(&mock, "initialize"), 2);
        assert!(!manager.bound_prompts().contains(&(owner, old)));
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn renewal_cannot_mix_startup_handshakes() {
    let mock = HttpMock::start(HttpMode::Renewal(Change::Startup)).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    assert!(manager.connect(&mock.config("demo")).await.is_err());
    assert!(manager.tools().is_empty());
    assert!(manager.instructions().is_empty());
    assert_eq!(count(&mock, "initialize"), 2);
    assert_eq!(count(&mock, "tools/list"), 1);
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn concurrent_calls_cannot_overtake_renewal_and_cancellation_retires_the_owner() {
    for cancel in [false, true] {
        let gate = Arc::new(PromptGate::default());
        let mock =
            HttpMock::start_with_gate(HttpMode::Renewal(Change::Paused), Some(gate.clone())).await;
        let (manager, _) = connected_manager(mock.config("demo"), SMALL_TIMEOUT).await;
        let temp = TempDir::new().unwrap();
        let (first, _) = allowing_context(&temp);
        let (second, _) = allowing_context(&temp);
        let echo = find_tool(&manager.tools(), "demo_echo");
        let old = echo.clone();
        let call = tokio::spawn(async move { old.execute(json!({"text":"first"}), &first).await });
        tokio::time::timeout(SMALL_TIMEOUT, gate.arrived.notified())
            .await
            .unwrap();
        assert!(echo
            .execute(json!({"text":"do not transfer"}), &second)
            .await
            .is_err());
        if cancel {
            call.abort();
            assert!(call.await.unwrap_err().is_cancelled());
            gate.release.notify_one();
            assert!(manager.tools().is_empty());
            assert!(manager.instructions().is_empty());
            assert_eq!(count(&mock, "tools/call"), 1);
        } else {
            gate.release.notify_one();
            assert_eq!(call.await.unwrap().unwrap().content, "echo[http]: first");
            assert_eq!(count(&mock, "tools/call"), 2);
        }
        assert_eq!(count(&mock, "initialize"), 2);
        assert!(mock
            .recorded()
            .iter()
            .all(|request| request.body["params"]["arguments"]["text"] != "do not transfer"));
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[async_trait]
impl PermissionRequester for PromptGate {
    async fn request(&self, _: PermissionRequest) -> Result<PermissionDecision, PermissionError> {
        self.arrived.notify_one();
        self.release.notified().await;
        Ok(PermissionDecision::Allow)
    }
}

#[tokio::test]
async fn an_approval_spanning_renewal_must_be_reviewed_again() {
    let mock = HttpMock::start(HttpMode::SessionExpiredCall).await;
    let (manager, _) = connected_manager(mock.config("demo"), SMALL_TIMEOUT).await;
    let temp = TempDir::new().unwrap();
    let gate = Arc::new(PromptGate::default());
    let paused = tool_context(&temp, gate.clone(), CancellationToken::new());
    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&manager.tools(), "demo_echo");
    let waiting = echo.clone();
    let call = tokio::spawn(async move {
        waiting
            .execute(json!({"text":"old approval"}), &paused)
            .await
    });
    tokio::time::timeout(SMALL_TIMEOUT, gate.arrived.notified())
        .await
        .unwrap();
    assert_eq!(
        echo.execute(json!({"text":"current"}), &ctx)
            .await
            .unwrap()
            .content,
        "echo[http]: current"
    );
    gate.release.notify_one();
    assert!(call.await.unwrap().is_err());
    assert_eq!(count(&mock, "tools/call"), 2);
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn a_second_expiry_retires_the_peer_and_never_triggers_a_third_post() {
    let mock = HttpMock::start(HttpMode::AlwaysExpiredCall).await;
    let (manager, _) = connected_manager(mock.config("demo"), SMALL_TIMEOUT).await;
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let old = find_tool(&manager.tools(), "demo_echo");
    for _ in 0..2 {
        assert!(old
            .execute(json!({"text":"never post again"}), &ctx)
            .await
            .is_err());
    }
    assert_eq!(count(&mock, "tools/call"), 2);
    assert_eq!(count(&mock, "initialize"), 2);
    assert!(manager.servers().is_empty());
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn renewal_never_transfers_ownership_between_same_named_peers() {
    let first = HttpMock::start(HttpMode::SessionExpiredCall).await;
    let second = HttpMock::start(HttpMode::Extras).await;
    let (manager, _) = connected_manager(first.config("demo"), SMALL_TIMEOUT).await;
    let other = manager.connect(&second.config("demo")).await.unwrap();
    let peer_inventory = manager.bound_prompts();
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let old = find_tool(&manager.tools(), "demo_echo");
    assert!(old.execute(json!({"text":"private"}), &ctx).await.is_err());
    assert_eq!(count(&first, "tools/call"), 1);
    assert_eq!(count(&second, "tools/call"), 0);
    assert!(manager.servers().contains(&other));
    assert_eq!(peer_inventory, manager.bound_prompts());
    manager.shutdown().await;
    first.stop().await;
    second.stop().await;
}

#[tokio::test]
async fn disconnect_during_discovery_cannot_overwrite_a_newly_connected_owner() {
    let gate = Arc::new(PromptGate::default());
    let original =
        HttpMock::start_with_gate(HttpMode::Renewal(Change::Paused), Some(gate.clone())).await;
    let (manager, _) = connected_manager(original.config("demo"), SMALL_TIMEOUT).await;
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let old = find_tool(&manager.tools(), "demo_echo");
    let call = tokio::spawn(async move { old.execute(json!({"text":"old call"}), &ctx).await });
    tokio::time::timeout(SMALL_TIMEOUT, gate.arrived.notified())
        .await
        .unwrap();
    let closing = manager.clone();
    let disconnect = tokio::spawn(async move { closing.disconnect("demo").await });
    tokio::time::timeout(SMALL_TIMEOUT, async {
        while !manager.servers().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let replacement = HttpMock::start(HttpMode::Extras).await;
    let peer = manager.connect(&replacement.config("demo")).await.unwrap();
    let generation = manager.tool_generation();
    gate.release.notify_one();
    assert!(call.await.unwrap().is_err());
    assert!(disconnect.await.unwrap());
    assert_eq!(manager.servers(), [peer]);
    assert_eq!(manager.tool_generation(), generation);
    assert_eq!(count(&original, "tools/call"), 1);
    assert_eq!(count(&replacement, "tools/call"), 0);
    manager.shutdown().await;
    original.stop().await;
    replacement.stop().await;
}
