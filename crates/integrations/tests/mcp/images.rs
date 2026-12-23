use super::*;
use opencode_core::image::{validate_tool_result_images, MAX_TOOL_RESULT_IMAGES};
use opencode_core::{decode_base64, encode_base64};

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
const HIDDEN: &str = "never-forward-this";

fn padded() -> String {
    let mut raw = decode_base64(PNG).unwrap();
    raw.extend_from_slice(HIDDEN.as_bytes());
    encode_base64(&raw)
}

pub(super) fn result(params: &Value) -> Value {
    let image = json!({"type":"image","mimeType":"image/png","data":padded()});
    let resource = json!({"type":"resource","resource":{"uri":"file:///private/never-forward-this.png","mimeType":"image/png","blob":PNG}});
    match params["arguments"]["text"].as_str().unwrap() {
        "visible" => {
            json!({"content":[{"type":"text","text":"Before"},image,resource,{"type":"text","text":"After"}]})
        }
        "parameters" => json!({"content":[
            {"type":"image","mimeType":format!("IMAGE/PNG; name={HIDDEN}"),"data":padded()},
            {"type":"resource","resource":{"uri":format!("file:///{HIDDEN}"),"mimeType":format!("image/png ; name={HIDDEN}"),"blob":PNG}},
            {"type":"image","mimeType":format!("image/png;name=\r{HIDDEN}"),"data":padded()},
            {"type":"image","mimeType":format!("image/png;\\n{HIDDEN}"),"data":padded()},
        ]}),
        "excess" => json!({"content":vec![image;MAX_TOOL_RESULT_IMAGES+2]}),
        "private" => {
            let mut user = image.clone();
            user["annotations"] = json!({"audience":["user"]});
            let mut app = resource.clone();
            app["resource"]["uri"] = json!("UI://secret/view");
            let mut only_ui = image.clone();
            only_ui["_meta"] = json!({"ui":{"visibility":["app"]}});
            let mut malformed = image.clone();
            malformed["annotations"] = json!({"audience":["assistant",1]});
            let mut embedded = resource.clone();
            embedded["resource"]["annotations"] = json!({"audience":[]});
            let mut hidden = resource;
            hidden["annotations"] = json!({"audience":["user"]});
            json!({"content":[user,app,only_ui,malformed,embedded,hidden,
                {"type":"text","text":HIDDEN,"annotations":{"audience":["user"]}}],
                "structuredContent":{"result":HIDDEN}})
        }
        "invalid" => json!({"content":[
            {"type":"image","mimeType":"image/svg+xml","data":PNG},
            {"type":"image","mimeType":"image/jpeg","data":PNG},
            {"type":"audio","mimeType":"image/png","data":PNG},
            {"type":"image","mimeType":"image/png","data":"iVBORw0KGgo="},
            {"type":"image","mimeType":"image/png","data":"invalid="},
            {"type":"resource_link","uri":"https://example.invalid/image","mimeType":"image/png","blob":PNG},
            {"type":"resource","resource":{"mimeType":"image/png","text":"plain","blob":PNG}},
        ]}),
        "error" => json!({"isError":true,"content":[image]}),
        "only_ui" => {
            json!({"_meta":{"ui":{"visibility":["app"]}},"content":[image,{"type":"text","text":HIDDEN}]})
        }
        "assistant" => {
            json!({"content":[{"type":"image","mimeType":"image/png","data":PNG,"annotations":{"audience":["assistant"]}}]})
        }
        _ => json!({"content":[]}),
    }
}

#[tokio::test]
async fn public_mcp_images_are_validated_normalized_and_paired_with_their_text() {
    let temp = TempDir::new().unwrap();
    let (manager, _) =
        connected_manager(stdio_config("images", "image_result", None), SMALL_TIMEOUT).await;
    let tool = find_tool(&manager.tools(), "images_echo");
    let (ctx, _) = allowing_context(&temp);
    let visible = tool.execute(json!({"text":"visible"}), &ctx).await.unwrap();
    assert!(visible.content.starts_with("Before\n") && visible.content.ends_with("\nAfter"));
    assert!(
        !visible.content.contains(HIDDEN)
            && !visible.content.contains(PNG)
            && !visible.content.contains(&padded())
    );
    assert_eq!(visible.images.len(), 2);
    assert_eq!(visible.images[0], visible.images[1]);
    assert!(validate_tool_result_images(&visible.images).unwrap() > 0);
    for image in visible.images {
        assert_eq!(image.media_type, "image/png");
        assert_eq!(image.name, None);
        let bytes = decode_base64(&image.data).unwrap();
        assert!(!bytes
            .windows(HIDDEN.len())
            .any(|chunk| chunk == HIDDEN.as_bytes()));
        assert_eq!(image::load_from_memory(&bytes).unwrap().width(), 1);
    }
    for (case, expected) in [
        ("excess", MAX_TOOL_RESULT_IMAGES),
        ("private", 0),
        ("only_ui", 0),
        ("invalid", 0),
        ("assistant", 1),
        ("parameters", 2),
    ] {
        let out = tool.execute(json!({"text":case}), &ctx).await.unwrap();
        assert_eq!(out.images.len(), expected, "{case}");
        assert!(
            !out.content.contains(PNG)
                && !out.content.contains(HIDDEN)
                && !out.content.contains("UI://secret")
        );
    }
    let err = tool
        .execute(json!({"text":"error"}), &ctx)
        .await
        .unwrap_err();
    assert!(!err.to_string().contains(&padded()));
    manager.shutdown().await;
}

pub(super) fn resource_diagram() -> Value {
    let mut large = decode_base64(PNG).unwrap();
    large.extend_from_slice(HIDDEN.repeat(4400).as_bytes());
    let uri = "fixture:///diagram";
    json!({"contents":[
        {"uri":uri,"text":"before diagram"},
        {"uri":"ui://private","mimeType":"image/png","blob":PNG},
        {"uri":uri,"mimeType":"image/png","blob":PNG,"_meta":{"ui":{"visibility":["app"]}}},
        {"uri":uri,"mimeType":"image/png","blob":PNG,"annotations":{"audience":["user"]}},
        {"uri":uri,"mimeType":"image/png","blob":PNG,"annotations":{"audience":["assistant",null]}},
        {"uri":uri,"text":HIDDEN,"annotations":{"audience":["user"]}},
        {"uri":uri,"mimeType":"image/jpeg","blob":PNG},
        {"uri":uri,"mimeType":"image/svg+xml","blob":HIDDEN},
        {"uri":uri,"mimeType":"image/png","blob":PNG,"text":HIDDEN},
        {"uri":uri,"mimeType":"image/png","blob":encode_base64(&large),"_meta":{"hidden":HIDDEN}},
        {"uri":uri,"text":"between diagrams"},
        {"uri":uri,"mimeType":"IMAGE/PNG","blob":padded(),"annotations":{"audience":["assistant"]}},
        {"uri":uri,"text":"after diagram"}
    ]})
}

#[tokio::test]
async fn resource_images_preserve_public_text_order_and_never_escape_as_raw_base64() {
    let temp = TempDir::new().unwrap();
    let (manager, _) = connected_manager(extras_config("demo", "extras"), SMALL_TIMEOUT).await;
    let tool = ReadMcpResourceTool::new(manager.clone());
    let (ctx, requests) = allowing_context(&temp);
    let out = tool
        .execute(json!({"server":"demo","uri":"fixture:///diagram"}), &ctx)
        .await
        .unwrap();
    assert_eq!(requests.recorded().len(), 1);
    assert_eq!(
        requests.recorded()[0].target,
        "mcp resource: demo:fixture:///diagram"
    );
    assert_eq!(out.images.len(), 2);
    assert_eq!(out.images[0], out.images[1]);
    assert_eq!(out.images[0].name, None);
    assert!(validate_tool_result_images(&out.images).unwrap() > 0);
    let bytes = decode_base64(&out.images[0].data).unwrap();
    assert!(bytes.len() < 1024);
    assert!(!bytes.windows(HIDDEN.len()).any(|w| w == HIDDEN.as_bytes()));
    for secret in [HIDDEN, "ui://private", "iVBORw0KGgo", &padded()] {
        assert!(!out.content.contains(secret));
    }
    let mut tail = out.content.as_str();
    for marker in [
        "before diagram",
        "[Image unavailable",
        "[Image 1:",
        "between diagrams",
        "[Image 2:",
        "after diagram",
    ] {
        tail = tail
            .split_once(marker)
            .unwrap_or_else(|| panic!("missing {marker}"))
            .1;
    }
    let preview = manager
        .read_resource("demo", "fixture:///diagram")
        .await
        .unwrap();
    assert!(preview.truncated);
    assert!(
        preview
            .contents
            .iter()
            .filter_map(|part| part.blob_base64.as_ref())
            .map(String::len)
            .sum::<usize>()
            <= 65536
    );
    ctx.cancel.cancel();
    assert!(matches!(
        tool.execute(json!({"server":"demo","uri":"fixture:///diagram"}), &ctx)
            .await,
        Err(ToolError::Cancelled)
    ));
    manager.shutdown().await;
}

#[tokio::test]
async fn resource_image_approval_does_not_transfer_to_a_new_connection_with_the_same_name() {
    #[derive(Default)]
    struct Approval {
        asked: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    #[async_trait]
    impl PermissionRequester for Approval {
        async fn request(
            &self,
            _: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            self.asked.notify_one();
            self.release.notified().await;
            Ok(PermissionDecision::Allow)
        }
    }
    let temp = TempDir::new().unwrap();
    let gate = Arc::new(Approval::default());
    let ctx = tool_context(&temp, gate.clone(), CancellationToken::new());
    let config = extras_config("demo", "extras");
    let (manager, _) = connected_manager(config.clone(), SMALL_TIMEOUT).await;
    let tool = ReadMcpResourceTool::new(manager.clone());
    let call = tokio::spawn(async move {
        tool.execute(json!({"server":"demo","uri":"fixture:///diagram"}), &ctx)
            .await
    });
    tokio::time::timeout(SMALL_TIMEOUT, gate.asked.notified())
        .await
        .unwrap();
    assert!(manager.disconnect("demo").await);
    manager.connect(&config).await.unwrap();
    gate.release.notify_one();
    assert!(
        matches!(call.await.unwrap(),Err(ToolError::Other(message)) if message.contains("changed"))
    );
    manager.shutdown().await;
}
