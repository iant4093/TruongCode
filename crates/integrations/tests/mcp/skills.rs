use super::*;
use opencode_integrations::mcp::McpProtocol;

const SKILLS: &str = "io.modelcontextprotocol/skills";

#[tokio::test]
async fn only_opted_in_registrations_advertise_skills_on_each_protocol() {
    for modern in [false, true] {
        for enabled in [false, true] {
            let mock = if modern {
                HttpMock::stateless(None).await
            } else {
                HttpMock::start(HttpMode::Json).await
            };
            let mut config = mock.config("remote");
            config.skills = enabled;
            config.protocol = Some(if modern {
                McpProtocol::Modern
            } else {
                McpProtocol::Legacy
            });
            let manager = McpManager::with_timeout(SMALL_TIMEOUT).with_app_views(true);
            manager.connect(&config).await.unwrap();
            let requests = mock.recorded();
            assert!(requests
                .iter()
                .any(|r| r.rpc_method() == Some("tools/list")));
            for request in requests {
                let Some(method) = request.rpc_method() else {
                    continue;
                };
                assert!(!matches!(
                    method,
                    "skills/get" | "skills/list" | "resources/read"
                ));
                let params = &request.body["params"];
                let extensions = if modern {
                    let caps = &params["_meta"]["io.modelcontextprotocol/clientCapabilities"];
                    assert!(caps["extensions"]["io.modelcontextprotocol/events"].is_object());
                    &caps["extensions"]
                } else if method == "initialize" {
                    &params["capabilities"]["extensions"]
                } else {
                    assert!(!params.to_string().contains(SKILLS));
                    continue;
                };
                assert!(extensions["io.modelcontextprotocol/ui"].is_object());
                assert_eq!(extensions.get(SKILLS), enabled.then(|| json!({})).as_ref());
            }
            manager.shutdown().await;
            mock.stop().await;
        }
    }
}

#[tokio::test]
async fn opted_in_resource_read_never_replays_or_transfers_to_a_renewed_session() {
    let mock = HttpMock::start(HttpMode::SessionExpiredRead).await;
    let mut config = mock.config("remote");
    config.skills = true;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    manager.connect(&config).await.unwrap();
    for _ in 0..2 {
        let err = manager
            .read_resource("remote", "file:///notes.md")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("MCP Skills session expired"), "{err}");
        assert!(!err.contains("notes.md"));
    }
    let requests = mock.recorded();
    let handshakes: Vec<_> = requests
        .iter()
        .filter(|r| r.rpc_method() == Some("initialize"))
        .collect();
    assert_eq!(handshakes.len(), 2);
    assert_eq!(
        handshakes[0].body["params"]["capabilities"]["extensions"][SKILLS],
        json!({})
    );
    assert!(handshakes[1].body["params"]["capabilities"]["extensions"]
        .get(SKILLS)
        .is_none());
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.rpc_method() == Some("resources/read"))
            .count(),
        1
    );
    manager.shutdown().await;
    mock.stop().await;
}
