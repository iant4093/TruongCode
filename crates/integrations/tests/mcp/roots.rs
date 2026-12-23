//! Capture both directions of the roots exchange through an actual stdio process.
use super::*;
use opencode_integrations::mcp::McpProtocol;
use tokio::io::{AsyncBufReadExt, BufReader as AsyncReader};

pub(super) fn serve(mode: &str, mut wire: std::net::TcpStream) {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut lines = stdin.lock().lines();
    while let Some(Ok(line)) = lines.next() {
        let request: Value = serde_json::from_str(&line).unwrap();
        let Some(id) = request.get("id") else {
            continue;
        };
        let method = request["method"].as_str().unwrap();
        let params = &request["params"];
        writeln!(wire, "{request}").unwrap();
        let result = if mode == "roots_legacy" {
            match method {
                "initialize" => rpc_result(id, mock_initialize_response("normal")),
                "tools/list" => mock_tools_list_response(id, "normal", params),
                "tools/call" => {
                    // Method type is wrong and the ID collides with the pending call.
                    // Also issue a real server request with the same numeric ID.
                    writeln!(
                        out,
                        "{}",
                        json!([
                            {"jsonrpc":"2.0","id":id,"method":1234},
                            {"jsonrpc":"2.0","id":id,"method":"roots/list"}
                        ])
                    )
                    .unwrap();
                    out.flush().unwrap();
                    let reply = lines.next().unwrap().unwrap();
                    writeln!(wire, "{reply}").unwrap();
                    mock_tools_call_response(id, params, "probe")
                }
                _ => rpc_error(id, -32601, "unsupported"),
            }
        } else if (method == "tools/list"
            && params["_meta"]["io.modelcontextprotocol/clientCapabilities"]["roots"].is_object()
            || method == "tools/call")
            && (params.get("inputResponses").is_none() || params["arguments"]["count"] == 2)
        {
            let mut requests = json!({"workspace":{"method":"roots/list"}});
            if params["arguments"]["count"] == 3 {
                requests["private"] = json!({"method":"elicitation/create","params":{}});
            }
            rpc_result(
                id,
                json!({"resultType":"input_required","inputRequests":requests,"requestState":"opaque-token"}),
            )
        } else {
            modern_reply(id, method, params)
        };
        writeln!(out, "{result}").unwrap();
        out.flush().unwrap();
    }
}

async fn capture(protocol: McpProtocol, share: bool) -> Vec<Value> {
    let registered = TempDir::new().unwrap();
    let temp = TempDir::new().unwrap();
    let dir = registered.path().join("mcp #100% 東京");
    std::fs::create_dir(&dir).unwrap();
    let path = dir.canonicalize().unwrap();
    #[cfg(windows)]
    let path = std::path::PathBuf::from(path.to_str().unwrap().strip_prefix(r"\\?\").unwrap());
    let expected = reqwest::Url::from_file_path(&path).unwrap().to_string();
    assert!(expected.contains("%23100%25%20"));
    let modern = protocol == McpProtocol::Modern;
    let (listener, address) = start_lifeline().await;
    let mut cfg = stdio_config(
        "probe",
        if modern {
            "roots_modern"
        } else {
            "roots_legacy"
        },
        Some(&path),
    );
    cfg.protocol = Some(protocol);
    cfg.env.insert(MOCK_LIFELINE_ENV.into(), address);
    cfg.share_cwd = share;
    let (manager, _) = connected_manager(cfg, SMALL_TIMEOUT).await;
    let wire = accept_lifeline(listener).await;
    let task = tokio::spawn(async move {
        let mut lines = AsyncReader::new(wire).lines();
        let mut wire = Vec::new();
        while let Ok(Some(line)) = lines.next_line().await {
            wire.push(serde_json::from_str::<Value>(&line).unwrap());
        }
        wire
    });
    let tool = find_tool(
        &manager.tools(),
        if modern { "probe_ping" } else { "probe_echo" },
    );
    let (ctx, _) = allowing_context(&temp);
    let reply = tool.execute(json!({"text":"ready","count":1}), &ctx).await;
    if !modern || share {
        let output = reply.unwrap();
        assert_eq!(
            output.content,
            if modern { "pong" } else { "echo[probe]: ready" }
        );
    } else {
        assert!(reply.is_err());
    }
    if modern && share {
        for count in [2, 3] {
            assert!(tool.execute(json!({"count":count}), &ctx).await.is_err());
        }
    }
    manager.shutdown().await;
    let wire = tokio::time::timeout(SMALL_TIMEOUT, task)
        .await
        .unwrap()
        .unwrap();
    let list = json!({"roots":[{"uri":expected}]});
    if !share {
        assert!(!format!("{wire:?}").contains("file://"));
    }
    if modern {
        for message in &wire {
            let params = &message["params"];
            assert_eq!(
                params["_meta"]["io.modelcontextprotocol/clientCapabilities"]["roots"].is_object(),
                share
            );
            if let Some(reply) = params.get("inputResponses") {
                assert!(share);
                assert_eq!(reply, &json!({"workspace":list}));
                assert_eq!(params["requestState"], "opaque-token");
            }
        }
    } else {
        assert_eq!(
            wire[0]["params"]["capabilities"]["roots"].is_object(),
            share
        );
        let reply = wire.last().unwrap();
        assert_eq!(reply["id"], wire[wire.len() - 2]["id"]);
        if share {
            assert_eq!(reply["result"], list);
        } else {
            assert_eq!(reply["error"]["code"], -32601);
        }
    }
    wire
}

#[tokio::test]
async fn legacy_root_goes_only_to_its_explicit_local_owner_and_cannot_consume_an_rpc() {
    for share in [false, true] {
        capture(McpProtocol::Legacy, share).await;
    }
}

#[tokio::test]
async fn stateless_root_retries_once_with_new_id_and_no_mixed_or_implicit_input() {
    for share in [false, true] {
        let wire = capture(McpProtocol::Modern, share).await;
        let calls: Vec<_> = wire
            .iter()
            .filter(|m| m["method"] == "tools/call")
            .collect();
        assert_eq!(calls.len(), if share { 5 } else { 1 });
        if share {
            assert_eq!(
                wire.iter().filter(|m| m["method"] == "tools/list").count(),
                2
            );
            for pair in [0, 2] {
                let (first, second) = (calls[pair], calls[pair + 1]);
                assert_ne!(first["id"], second["id"]);
                assert!(first["params"].get("inputResponses").is_none());
                assert_eq!(first["params"]["arguments"], second["params"]["arguments"]);
                assert_eq!(first["params"]["_meta"], second["params"]["_meta"]);
                assert!(second["params"]["inputResponses"].is_object());
            }
        }
    }
}

#[tokio::test]
async fn sharing_rejects_implicit_or_relative_working_directory_before_spawn() {
    for path in [None, Some(Path::new(".")), Some(Path::new("relative"))] {
        let mut cfg = stdio_config("probe", "crash", path);
        cfg.protocol = Some(McpProtocol::Legacy);
        cfg.share_cwd = true;
        let manager = McpManager::with_timeout(SMALL_TIMEOUT);
        assert!(matches!(
            manager.connect(&cfg).await,
            Err(McpError::InvalidConfig { .. })
        ));
        manager.shutdown().await;
    }
}
