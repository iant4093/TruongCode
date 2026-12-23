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
