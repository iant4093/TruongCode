use super::*;
use opencode_core::event::AgentEvent;

pub(super) fn samples(params: &Value) -> Vec<Value> {
    let token = params["_meta"]["progressToken"].as_str().unwrap();
    assert!(Uuid::parse_str(token).is_ok());
    let item = |token: &str, current: u64| {
        json!({"jsonrpc":"2.0","method":"notifications/progress",
        "params":{"progressToken":token,"progress":current,"total":200,"message":"private server text"}})
    };
    vec![
        item(&Uuid::new_v4().to_string(), 20),
        json!([item(token, 50), item(token, 4), item(token, 50)]),
        item(token, 200),
    ]
}

#[tokio::test]
async fn tokens_are_per_call_and_numeric_progress_is_local_on_stdio_and_http_sse() {
    let mock = HttpMock::start(HttpMode::Sse).await;
    let temp = TempDir::new().unwrap();
    let mut modern = stdio_config("stdio", "modern", None);
    modern.protocol = Some(opencode_integrations::mcp::McpProtocol::Modern);
    for (config, name, input) in [
        (
            modern,
            "stdio_ping",
            json!({"place":{"label":"tc-progress"}}),
        ),
        (
            mock.config("stream"),
            "stream_echo",
            json!({"text":"tc-progress"}),
        ),
    ] {
        let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
        let tool = find_tool(&manager.tools(), name);
        let (ctx, _) = allowing_context(&temp);
        let (other, _) = allowing_context(&temp);
        let mut first = ctx.events.subscribe();
        let mut second = other.events.subscribe();
        let (left, right) = tokio::join!(
            tool.execute(input.clone(), &ctx),
            tool.execute(input, &other)
        );
        for result in [left, right] {
            let out = result.unwrap();
            assert!(matches!(
                out.content.as_str(),
                "pong" | "echo[http]: tc-progress"
            ));
        }
        for (owner, rx) in [(&ctx, &mut first), (&other, &mut second)] {
            let mut lines = Vec::new();
            while let Ok(event) = rx.try_recv() {
                match event {
                    AgentEvent::ToolCallProgress {
                        session_id,
                        call_id,
                        delta,
                    } => {
                        assert_eq!(session_id, owner.session_id);
                        assert_eq!(call_id, owner.call_id);
                        lines.push(delta);
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            assert_eq!(lines, ["MCP progress · 25%", " → 100%"]);
        }
        manager.shutdown().await;
    }
    let requests = mock.recorded();
    let tokens = requests
        .iter()
        .filter_map(|request| request.body["params"]["_meta"]["progressToken"].as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(tokens.len(), 2);
    assert!(requests
        .iter()
        .filter(|r| r.rpc_method() != Some("tools/call"))
        .all(|r| r.body["params"]["_meta"].get("progressToken").is_none()));
    mock.stop().await;
}
