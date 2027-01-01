//! A real line-oriented local peer. No sockets, remote services or user data.
use super::*;

#[derive(Default)]
pub(super) struct Peer {
    seen: Vec<String>,
    waiting: Option<Value>,
}

impl Peer {
    pub(super) fn send(
        &mut self,
        out: &mut impl std::io::Write,
        id: &Value,
        params: &Value,
        reply: &Value,
    ) {
        let text = params["arguments"]["text"].as_str().unwrap();
        self.seen.push(text.to_owned());
        match text {
            "broken" => writeln!(
                out,
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"text":"private unfinished"#
            )
            .unwrap(),
            "trailing" => writeln!(out, "{reply}x").unwrap(),
            "prefix" => writeln!(out, "worker ready: {reply}").unwrap(),
            "noisy" => {
                writeln!(
                    out,
                    r#"{{"jsonrpc":"2.0","id":{id},"method":"ping","result":"partial"#
                )
                .unwrap();
                writeln!(out, r#"{{"jsonrpc":"2.0","result":{{"id":{id}}}}}?"#).unwrap();
                writeln!(out, "log: {reply} incomplete").unwrap();
                writeln!(out, "{reply}").unwrap();
            }
            "first" | "second" => {
                if let Some(other) = self.waiting.take() {
                    let (ok, bad) = if text == "first" {
                        (&other, reply)
                    } else {
                        (reply, &other)
                    };
                    writeln!(out, "{bad} extra").unwrap();
                    writeln!(out, "{ok}").unwrap();
                } else {
                    self.waiting = Some(reply.clone());
                }
            }
            "report" => {
                writeln!(out, "{}", rpc_result(id, text_result(self.seen.join(",")))).unwrap()
            }
            _ => writeln!(out, "{reply}").unwrap(),
        }
    }
}

#[tokio::test]
async fn malformed_replies_settle_only_the_affected_call_without_replay_or_restart() {
    let dir = TempDir::new().unwrap();
    let (manager, _) = connected_manager(
        stdio_config("local", "framing", Some(dir.path())),
        SMALL_TIMEOUT,
    )
    .await;
    let (ctx, _) = allowing_context(&dir);
    let tools = manager.tools();
    let echo = find_tool(&tools, "local_echo");
    let call = |text: &str| echo.execute(json!({"text":text}), &ctx);
    let invalid = |err: ToolError| {
        assert_eq!(
            err,
            ToolError::Other(
                "MCP protocol error: Invalid JSON in response from local MCP server.".into()
            )
        );
    };
    for key in ["broken", "trailing"] {
        invalid(call(key).await.unwrap_err());
    }
    for key in ["noisy", "prefix"] {
        assert_eq!(
            call(key).await.unwrap().content,
            format!("echo[local]: {key}")
        );
    }
    let (bad, ok) = tokio::join!(biased;call("first"),call("second"));
    invalid(bad.unwrap_err());
    assert_eq!(ok.unwrap().content, "echo[local]: second");
    let report = call("report").await.unwrap().content;
    assert!(
        matches!(
            report.as_str(),
            "broken,trailing,noisy,prefix,first,second,report"
                | "broken,trailing,noisy,prefix,second,first,report"
        ),
        "{report}"
    );
    manager.shutdown().await;
}
