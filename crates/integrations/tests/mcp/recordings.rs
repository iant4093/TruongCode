use super::*;
use opencode_core::{encode_base64, RecordingInput, ToolMediaSupport};

const PRIVATE: &str = "hidden-capture-identity";

fn wave() -> String {
    encode_base64(b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0")
}
fn video() -> String {
    encode_base64(b"\x1A\x45\xDF\xA3\x87\x42\x82\x84webm\x18\x53\x80\x67\xff\x16\x54\xae\x6b\x85\xae\x83\x83\x81\x01\x1f\x43\xb6\x75\x81\x00")
}
fn native() -> ToolMediaSupport {
    ToolMediaSupport {
        documents: false,
        recordings: Some(RecordingInput::AudioVideo),
    }
}

pub(super) fn inline(params: &Value) -> Value {
    let mut result = json!({"content":[
        {"type":"text","text":"before"},
        {"type":"audio","mimeType":"audio/wav","data":wave(),"annotations":{"audience":["user"]}},
        {"type":"audio","mimeType":"audio/wav","data":wave(),"_meta":{"ui":{"visibility":["app"]}}},
        {"type":"audio","mimeType":"video/webm","data":video()},
        {"type":"audio","mimeType":"audio/wav","data":wave(),"blob":PRIVATE},
        {"type":"resource","resource":{"uri":"https://demo.invalid/video?auth=key","blob":video(),"mimeType":"video/webm"}},
        {"type":"resource","resource":{"uri":"docs:///private","blob":video(),"mimeType":"video/webm","annotations":{"audience":["user"]}}},
        {"type":"resource","resource":{"uri":"ui://private","blob":wave(),"mimeType":"audio/wav"}},
        {"type":"audio","mimeType":"audio/wav","data":"invalid"},
        {"type":"audio","mimeType":format!("audio/x-wav; name={PRIVATE}"),"data":wave()},
        {"type":"resource","resource":{"uri":"demo:///clip","blob":video(),"mimeType":"video/webm"}},
        {"type":"text","text":"after"}
    ]});
    match params["arguments"]["text"].as_str() {
        Some("private") => result["annotations"] = json!({"audience":["user"]}),
        Some("error") => result["isError"] = json!(true),
        Some("bad") => result["isError"] = json!("bad"),
        Some("hidden") => result["_meta"] = json!({"ui":{"visibility":["app"]}}),
        Some("only resource") => result["content"] = json!([result["content"][10].clone()]),
        _ => {}
    }
    result
}

#[tokio::test]
async fn mcp_recordings_require_a_native_route_and_visible_approved_media() {
    let temp = TempDir::new().unwrap();
    let (manager, _) = connected_manager(
        stdio_config("capture", "recording_result", None),
        SMALL_TIMEOUT,
    )
    .await;
    let tool = find_tool(&manager.tools(), "capture_echo");
    for label in [
        "plain", "pdf only", "private", "hidden", "bad", "error", "live",
    ] {
        let (ctx, review) = allowing_context(&temp);
        let input = json!({"text":label,"recordings":true});
        let result = match label {
            "plain" => tool.execute(input, &ctx).await,
            "pdf only" => tool.execute_with_native_documents(input, &ctx).await,
            _ => tool.execute_with_native_media(input, &ctx, native()).await,
        };
        let requests = review.recorded();
        let debug = format!("{result:?} {requests:?}");
        for secret in [
            PRIVATE,
            &wave(),
            &video(),
            "auth=key",
            "ui://",
            "docs:///private",
        ] {
            assert!(!debug.contains(secret), "{secret}");
        }
        assert_eq!(
            requests.len(),
            if label == "live" { 3 } else { 1 },
            "{label}"
        );
        assert_eq!(requests[0].target, "capture_echo");
        if label == "error" {
            assert!(result.is_err());
            continue;
        }
        if label == "bad" {
            let error = result.unwrap_err();
            assert!(
                matches!(&error,ToolError::Other(message) if message=="MCP protocol error: tools/call returned a non-boolean isError flag.")
            );
            for marker in ["before", "after", "demo:///clip", "demo.invalid/video"] {
                assert!(!debug.contains(marker), "{marker}");
            }
            continue;
        }
        let output = result.unwrap();
        assert!(output.documents.is_empty());
        if label != "live" {
            assert!(output.recordings.is_empty());
            continue;
        }
        assert!(output.content.contains("before") && output.content.contains("after"));
        assert_eq!(requests[1].action, PermissionAction::Read);
        assert_eq!(requests[1].target, "mcp resource: capture:demo:///clip");
        assert_eq!(requests[2].action, PermissionAction::Mcp);
        assert_eq!(requests[2].target, "mcp recording: capture_echo");
        let description = requests[2].description.as_deref().unwrap();
        for label in [
            "audio/wav",
            "video/webm",
            "46 bytes",
            "metadata",
            "this turn",
        ] {
            assert!(description.contains(label), "{description}");
        }
        assert_eq!(output.recordings.len(), 2);
        assert_eq!(output.recordings[0].data, wave());
        assert_eq!(output.recordings[1].data, video());
        assert!(output.recordings.iter().all(|v| v.name.is_none()));
        assert!(!serde_json::to_string(&output).unwrap().contains(&wave()));
    }
    manager.shutdown().await;
}

#[derive(Default)]
struct Hold {
    asked: tokio::sync::Notify,
    ready: tokio::sync::Notify,
    block_read: bool,
}
#[async_trait]
impl PermissionRequester for Hold {
    async fn request(&self, r: PermissionRequest) -> Result<PermissionDecision, PermissionError> {
        if r.action == PermissionAction::Read && self.block_read {
            return Ok(PermissionDecision::Deny);
        }
        if !r.target.starts_with("mcp recording:") {
            return Ok(PermissionDecision::Allow);
        }
        self.asked.notify_one();
        self.ready.notified().await;
        Ok(PermissionDecision::Deny)
    }
}
#[tokio::test]
async fn a_denied_or_interrupted_transfer_never_replays_the_tool_or_returns_audio() {
    let temp = TempDir::new().unwrap();
    let (manager, _) = connected_manager(
        stdio_config("capture", "recording_result", None),
        SMALL_TIMEOUT,
    )
    .await;
    let tool = find_tool(&manager.tools(), "capture_echo");
    let hold = Arc::new(Hold {
        block_read: true,
        ..Default::default()
    });
    let ctx = tool_context(&temp, hold.clone(), CancellationToken::new());
    let denied = tokio::time::timeout(
        SMALL_TIMEOUT,
        tool.execute_with_native_media(json!({"text":"only resource"}), &ctx, native()),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(denied.recordings.is_empty());
    assert!(denied.content.contains("withheld"));
    for mode in ["deny", "cancel", "retire"] {
        let gate = Arc::new(Hold::default());
        let token = CancellationToken::new();
        let ctx = tool_context(&temp, gate.clone(), token.clone());
        let tool = tool.clone();
        let run = tokio::spawn(async move {
            tool.execute_with_native_media(json!({"text":"live"}), &ctx, native())
                .await
        });
        tokio::time::timeout(SMALL_TIMEOUT, gate.asked.notified())
            .await
            .unwrap();
        match mode {
            "deny" => gate.ready.notify_one(),
            "cancel" => token.cancel(),
            _ => {
                assert!(manager.disconnect("capture").await);
            }
        }
        let result = tokio::time::timeout(SMALL_TIMEOUT, run)
            .await
            .unwrap()
            .unwrap();
        match mode {
            "deny" => {
                let output = result.unwrap();
                assert!(output.recordings.is_empty());
                assert!(output.content.contains("before") && output.content.contains("withheld"));
            }
            "cancel" => assert!(matches!(result, Err(ToolError::Cancelled))),
            _ => assert!(matches!(result, Err(ToolError::Other(_)))),
        }
    }
    manager.shutdown().await;
}

pub(super) fn read(uri: &str) -> Value {
    let caption = if uri.ends_with("clipped") {
        "z".repeat(MAX_RESOURCE_READ_BYTES + 1)
    } else {
        "visible caption".into()
    };
    json!({"contents":[
        {"uri":uri,"text":caption},
        {"uri":"file:///private","mimeType":"audio/wav","blob":wave(),"text":PRIVATE},
        {"uri":"data:audio/wav;base64,private","mimeType":"audio/wav","blob":wave()},
        {"uri":"demo:///private","mimeType":"audio/wav","blob":wave(),"annotations":{"audience":["user"]}},
        {"uri":"demo:///private","mimeType":"audio/wav","blob":wave(),"_meta":{"ui":{"visibility":["app"]}}},
        {"uri":"https://demo.invalid/files?token=private","mimeType":"video/webm","blob":video()},
        {"uri":uri,"mimeType":format!("audio/wav;name={PRIVATE}"),"blob":wave()},
        {"uri":"demo:///second","mimeType":"video/webm","blob":video()},
        {"uri":uri,"text":"end caption"}
    ]})
}

#[tokio::test]
async fn mcp_read_only_offers_recordings_inside_the_public_projection_on_a_native_route() {
    let temp = TempDir::new().unwrap();
    let (manager, _) = connected_manager(extras_config("media", "extras"), SMALL_TIMEOUT).await;
    let tool = ReadMcpResourceTool::new(manager.clone());
    for mode in ["plain", "pdf", "live", "clipped"] {
        let (ctx, requests) = allowing_context(&temp);
        let uri = if mode == "clipped" {
            "fixture:///clipped"
        } else {
            "fixture:///recording"
        };
        let args = json!({"server":"media","uri":uri});
        let out = match mode {
            "plain" => tool.execute(args, &ctx).await,
            "pdf" => tool.execute_with_native_documents(args, &ctx).await,
            _ => tool.execute_with_native_media(args, &ctx, native()).await,
        }
        .unwrap();
        let approvals = requests.recorded();
        assert_eq!(
            approvals.len(),
            if mode == "live" { 3 } else { 1 },
            "{mode}"
        );
        assert_eq!(approvals[0].action, PermissionAction::Read);
        assert_eq!(approvals[0].target, format!("mcp resource: media:{uri}"));
        let text = format!("{out:?} {approvals:?}");
        for hidden in [
            PRIVATE,
            "file:///private",
            "data:audio/",
            "demo:///private",
            "token=private",
            &wave(),
            &video(),
        ] {
            assert!(!text.contains(hidden), "{hidden}");
        }
        if mode == "clipped" {
            assert!(out.truncated);
        } else {
            assert!(out.content.contains("visible caption") && out.content.contains("end caption"));
        }
        if mode != "live" {
            assert!(out.recordings.is_empty());
            continue;
        }
        assert!(approvals[0]
            .description
            .as_deref()
            .unwrap()
            .contains("recording"));
        assert_eq!(approvals[1].action, PermissionAction::Read);
        assert_eq!(approvals[1].target, "mcp resource: media:demo:///second");
        assert_eq!(approvals[2].action, PermissionAction::Mcp);
        assert_eq!(
            approvals[2].target,
            "mcp recording: media:read_mcp_resource"
        );
        assert_eq!(out.recordings.len(), 2);
        assert_eq!(out.recordings[0].data, wave());
        assert_eq!(out.recordings[1].data, video());
    }
    manager.shutdown().await;
}

#[tokio::test]
async fn cancelling_or_replacing_a_resource_server_during_recording_review_disarms_transfer() {
    let temp = TempDir::new().unwrap();
    let config = extras_config("media", "extras");
    let (manager, _) = connected_manager(config.clone(), SMALL_TIMEOUT).await;
    for mode in ["deny", "cancel", "replace"] {
        let tool = ReadMcpResourceTool::new(manager.clone());
        let token = CancellationToken::new();
        let gate = Arc::new(Hold::default());
        let ctx = tool_context(&temp, gate.clone(), token.clone());
        let run = tokio::spawn(async move {
            tool.execute_with_native_media(
                json!({"server":"media","uri":"fixture:///recording"}),
                &ctx,
                native(),
            )
            .await
        });
        tokio::select! {
            _=gate.asked.notified()=>{},
            _=tokio::time::sleep(SMALL_TIMEOUT)=>panic!("transfer review was not shown"),
        }
        match mode {
            "deny" => gate.ready.notify_one(),
            "cancel" => token.cancel(),
            _ => {
                assert!(manager.disconnect("media").await);
                manager.connect(&config).await.unwrap();
                gate.ready.notify_one();
            }
        }
        let result = tokio::time::timeout(SMALL_TIMEOUT, run)
            .await
            .unwrap()
            .unwrap();
        match mode {
            "deny" => {
                let out = result.unwrap();
                assert!(out.recordings.is_empty());
                assert!(
                    out.content.contains("withheld") && out.content.contains("visible caption")
                );
            }
            "cancel" => assert!(matches!(result, Err(ToolError::Cancelled))),
            _ => assert!(
                matches!(result,Err(ToolError::Other(message)) if message.contains("changed"))
            ),
        }
    }
    manager.shutdown().await;
}
