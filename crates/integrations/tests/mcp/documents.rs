use super::*;
use opencode_core::encode_base64;

const SECRET: &str = "must-not-appear-in-text";

fn pdf(name: &str, padding: usize) -> String {
    let mut data = format!("%PDF-1.7\n{name}\n").into_bytes();
    data.resize(data.len() + padding, b' ');
    data.extend_from_slice(b"\n%%EOF\n");
    encode_base64(&data)
}

pub(super) fn manual(uri: &str) -> Value {
    let hidden = pdf(SECRET, 0);
    json!({"contents":[
        {"uri":uri,"text":"start"},
        {"uri":uri,"mimeType":format!("APPLICATION/PDF ; name={SECRET}"),"blob":pdf("first",60_000)},
        {"uri":"ui://app/hidden","mimeType":"application/pdf","blob":hidden},
        {"uri":uri,"mimeType":"application/pdf","blob":hidden,"_meta":{"ui":{"visibility":["app"]}}},
        {"uri":uri,"mimeType":"application/pdf","blob":hidden,"annotations":{"audience":["user"]}},
        {"uri":uri,"mimeType":"application/pdf","blob":hidden,"annotations":{"audience":["assistant",false]}},
        {"uri":uri,"mimeType":"application/pdf","blob":hidden,"text":SECRET},
        {"uri":uri,"mimeType":"application/pdf","text":SECRET},
        {"uri":uri,"mimeType":"application/pdf","blob":SECRET},
        {"uri":uri,"mimeType":format!("application/pdf;name=\r{SECRET}"),"blob":hidden},
        {"uri":uri,"mimeType":"application/octet-stream","blob":hidden},
        {"uri":uri,"blob":hidden},
        {"uri":format!("data:application/pdf;base64,{hidden}"),"mimeType":"application/pdf","blob":hidden},
        {"mimeType":"application/pdf","blob":hidden},
        {"uri":uri,"text":"middle"},
        {"uri":uri,"mimeType":"application/pdf","blob":pdf("second",20),"annotations":{"audience":["assistant"]}},
        {"uri":uri,"mimeType":"application/pdf","blob":hidden},
        {"uri":uri,"text":"end of manual"}
    ]})
}

#[tokio::test]
async fn resource_pdf_reads_keep_only_two_verified_files_and_never_spill_base64_into_text() {
    let temp = TempDir::new().unwrap();
    let (manager, _) = connected_manager(extras_config("demo", "extras"), SMALL_TIMEOUT).await;
    let tool = ReadMcpResourceTool::new(manager.clone());
    let args = json!({"server":"demo","uri":"fixture:///manual"});
    let denied = Arc::new(RecordingPermissionRequester::new(PermissionDecision::Deny));
    let ctx = tool_context(&temp, denied.clone(), CancellationToken::new());
    let error = tool.execute(args.clone(), &ctx).await.unwrap_err();
    assert!(matches!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Read,
            ..
        }
    ));
    assert_eq!(
        denied.recorded()[0].target,
        "mcp resource: demo:fixture:///manual"
    );
    let (ctx, requests) = allowing_context(&temp);
    let out = tool.execute(args, &ctx).await.unwrap();
    assert_eq!(requests.recorded().len(), 1);
    assert_eq!(out.documents.len(), 2);
    assert_eq!(out.documents[0].data, pdf("first", 60_000));
    assert_eq!(out.documents[1].data, pdf("second", 20));
    assert!(out
        .documents
        .iter()
        .all(|doc| doc.name.is_none() && doc.media_type == "application/pdf"));
    assert!(out.images.is_empty());
    let rendered = serde_json::to_string(&out).unwrap();
    for value in [
        SECRET,
        "hidden",
        "JVBERi0",
        "data:application/pdf",
        "ui://",
        "name=",
    ] {
        assert!(!rendered.contains(value), "{value}");
        assert!(!format!("{out:?}").contains(value));
    }
    let mut tail = out.content.as_str();
    for marker in [
        "start",
        "[PDF 1 received",
        "[PDF unavailable",
        "middle",
        "[PDF 2 received",
        "end of manual",
    ] {
        tail = tail
            .split_once(marker)
            .unwrap_or_else(|| panic!("missing {marker}"))
            .1;
    }
    let preview = manager
        .read_resource("demo", "fixture:///manual")
        .await
        .unwrap();
    assert!(preview.truncated);
    assert_eq!(
        preview.contents[1].blob_base64.as_ref().unwrap().len(),
        65536 - 5
    );
    manager.shutdown().await;
}
