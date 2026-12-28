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

pub(super) fn inline(params: &Value) -> Value {
    let visible = pdf("report", 96);
    let private = pdf(SECRET, 0);
    let mut result = json!({"content":[
        {"type":"text","text":"Start"},
        {"type":"resource","resource":{"uri":"ui://files/panel","mimeType":"application/pdf","blob":private}},
        {"type":"resource","resource":{"uri":"docs:///hidden","mimeType":"application/pdf","blob":private,"annotations":{"audience":["user"]}}},
        {"type":"resource","annotations":{"audience":["user"]},"resource":{"uri":"docs:///other","mimeType":"application/pdf","blob":private}},
        {"type":"resource","resource":{"uri":"data:application/pdf;base64,SECRET","mimeType":"application/pdf","blob":private}},
        {"type":"resource","resource":{"uri":"https://x.invalid/report?secret=yes","mimeType":"application/pdf","blob":private}},
        {"type":"resource","resource":{"uri":"https://i:p@x.invalid/private","mimeType":"application/pdf","blob":private}},
        {"type":"resource","resource":{"uri":"docs:///ambiguous","mimeType":"application/pdf","text":SECRET,"blob":private}},
        {"type":"resource","resource":{"uri":"docs:///broken","mimeType":"application/pdf","blob":"invalid"}},
        {"type":"resource","resource":{"uri":"docs:///report","mimeType":format!("application/pdf;name={SECRET}"),"blob":visible}},
        {"type":"resource","resource":{"uri":"docs:///report","mimeType":"application/pdf","blob":private}},
        {"type":"resource","resource":{"uri":"docs:///second","mimeType":"application/pdf","blob":pdf("second",30)}},
        {"type":"resource","resource":{"uri":"docs:///third","mimeType":"application/pdf","blob":private}},
        {"type":"text","text":"End"}
    ]});
    match params["arguments"]["text"].as_str() {
        Some("private") => result["annotations"] = json!({"audience":["user"]}),
        Some("error") => result["isError"] = json!(true),
        Some("bad flag") => result["isError"] = json!("false"),
        _ => {}
    }
    result
}

#[tokio::test]
async fn approved_inline_documents_are_filtered_rechecked_and_never_persisted() {
    let temp = TempDir::new().unwrap();
    let (manager, _) =
        connected_manager(stdio_config("docs", "pdf_result", None), SMALL_TIMEOUT).await;
    let tool = find_tool(&manager.tools(), "docs_echo");
    for label in ["plain", "private", "bad flag", "error", "live"] {
        let (ctx, requests) = allowing_context(&temp);
        let args = json!({"text":label});
        let result = if label == "plain" {
            tool.execute(args, &ctx).await
        } else {
            tool.execute_with_native_documents(args, &ctx).await
        };
        let approvals = requests.recorded();
        assert_eq!(approvals[0].action, PermissionAction::Mcp);
        assert_eq!(
            approvals.len(),
            if label == "live" { 3 } else { 1 },
            "{label}"
        );
        if label == "error" {
            let err = result.unwrap_err().to_string();
            assert!(!err.contains(SECRET) && !err.contains("JVBERi0"));
            continue;
        }
        // A malformed status must withhold the *entire* response. Check
        // the same private markers on the error and the approval record.
        let view = if label == "bad flag" {
            let error = result.unwrap_err();
            assert!(
                matches!(&error,ToolError::Other(message) if message=="MCP protocol error: tools/call returned a non-boolean isError flag.")
            );
            let view = format!("{error:?} {error} {approvals:?}");
            assert!(!view.contains("Start") && !view.contains("End") && !view.contains("docs:///"));
            view
        } else {
            let out = result.unwrap();
            if label == "live" {
                assert_eq!(out.documents.len(), 2);
                assert_eq!(out.documents[0].data, pdf("report", 96));
                assert_eq!(out.documents[1].data, pdf("second", 30));
                assert_eq!(approvals[1].action, PermissionAction::Read);
                assert_eq!(approvals[1].target, "mcp resource: docs:docs:///report");
                assert_eq!(approvals[2].target, "mcp resource: docs:docs:///second");
                assert!(approvals[1]
                    .description
                    .as_deref()
                    .unwrap()
                    .contains("all pages"));
            } else {
                assert!(out.documents.is_empty());
            }
            format!(
                "{out:?} {approvals:?} {}",
                serde_json::to_string(&out).unwrap()
            )
        };
        for text in [
            SECRET,
            "JVBERi0",
            "?secret=yes",
            "i:p@",
            "name=",
            "data:application/pdf",
        ] {
            assert!(!view.contains(text), "{label}: {text}");
        }
    }
    manager.shutdown().await;
}

#[derive(Default)]
struct InlineGate {
    shown: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait]
impl PermissionRequester for InlineGate {
    async fn request(&self, r: PermissionRequest) -> Result<PermissionDecision, PermissionError> {
        match r.action {
            PermissionAction::Mcp => Ok(PermissionDecision::Allow),
            PermissionAction::Read => {
                self.shown.notify_one();
                self.release.notified().await;
                Ok(PermissionDecision::Deny)
            }
            _ => panic!("unexpected action"),
        }
    }
}

#[tokio::test]
async fn inline_read_denial_keeps_text_and_retirement_never_releases_pending_bytes() {
    let temp = TempDir::new().unwrap();
    let (manager, _) =
        connected_manager(stdio_config("docs", "pdf_result", None), SMALL_TIMEOUT).await;
    let tool = find_tool(&manager.tools(), "docs_echo");
    for step in ["deny", "cancel", "retire"] {
        let gate = Arc::new(InlineGate::default());
        let cancel = CancellationToken::new();
        let ctx = tool_context(&temp, gate.clone(), cancel.clone());
        let tool = tool.clone();
        let call = tokio::spawn(async move {
            tool.execute_with_native_documents(json!({"text":"live"}), &ctx)
                .await
        });
        tokio::time::timeout(SMALL_TIMEOUT, gate.shown.notified())
            .await
            .unwrap();
        match step {
            "deny" => gate.release.notify_one(),
            "cancel" => cancel.cancel(),
            _ => assert!(manager.disconnect("docs").await),
        }
        let outcome = tokio::time::timeout(SMALL_TIMEOUT, call)
            .await
            .unwrap()
            .unwrap();
        match step {
            "deny" => {
                let out = outcome.unwrap();
                assert!(out.documents.is_empty());
                assert!(
                    out.content.starts_with("Start\n")
                        && out.content.contains("\nEnd\n")
                        && out.content.contains("withheld")
                );
            }
            "cancel" => assert!(matches!(outcome, Err(ToolError::Cancelled))),
            _ => assert!(outcome.unwrap_err().to_string().contains("changed")),
        }
    }
    manager.shutdown().await;
}

#[tokio::test]
async fn resource_read_approval_describes_possible_pdf_transfer_only_for_a_native_model() {
    let temp = TempDir::new().unwrap();
    let (manager, _) = connected_manager(extras_config("demo", "extras"), SMALL_TIMEOUT).await;
    let tool = ReadMcpResourceTool::new(manager.clone());
    for explicit in [true, false] {
        for native in [true, false] {
            // A tool argument must never grant the capability.
            let mut args = json!({"uri":"fixture:///manual", "native_pdf": !native});
            if explicit {
                args["server"] = "demo".into();
            }
            let (ctx, requests) = allowing_context(&temp);
            let output = if native {
                tool.execute_with_native_documents(args.clone(), &ctx).await
            } else {
                tool.execute(args.clone(), &ctx).await
            }
            .unwrap();
            assert_eq!(output.documents.len(), 2);
            let recorded = requests.recorded();
            let mut targets = vec!["mcp resource: demo:fixture:///manual"];
            if !explicit {
                targets.insert(0, "mcp resource: fixture:///manual");
            }
            assert_eq!(recorded.len(), targets.len());
            for (request, target) in recorded.iter().zip(targets) {
                assert_eq!(request.target, target);
                assert_eq!(request.action, PermissionAction::Read);
                if native {
                    let message = request.description.as_deref().unwrap();
                    for part in ["model", "PDF", "all pages", "metadata", "this turn"] {
                        assert!(message.contains(part), "{message}");
                    }
                    assert!(!message.contains("fixture:"));
                } else {
                    assert!(request.description.is_none());
                }
            }
            let deny = Arc::new(RecordingPermissionRequester::new(PermissionDecision::Deny));
            let ctx = tool_context(&temp, deny.clone(), CancellationToken::new());
            let result = if native {
                tool.execute_with_native_documents(args, &ctx).await
            } else {
                tool.execute(args, &ctx).await
            };
            assert!(matches!(
                result,
                Err(ToolError::PermissionDenied {
                    action: PermissionAction::Read,
                    ..
                })
            ));
            assert_eq!(deny.recorded().len(), 1);
            assert_eq!(deny.recorded()[0].description, recorded[0].description);
            assert_eq!(deny.recorded()[0].target, recorded[0].target);
        }
    }
    manager.shutdown().await;
}
