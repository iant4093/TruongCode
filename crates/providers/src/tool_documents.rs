//! Guard native PDF and recording tool results at the provider boundary. Request callers
//! outside the agent must meet the same route, framing and batch limits.
use opencode_core::document::{
    tool_pdf_size, MAX_TURN_TOOL_DOCUMENTS, MAX_TURN_TOOL_DOCUMENT_BYTES,
};
use opencode_core::recording::{
    tool_recording_size, MAX_TURN_TOOL_RECORDINGS, MAX_TURN_TOOL_RECORDING_BYTES,
};
use opencode_core::{CompletionRequest, MessagePart, Provider, ProviderError, Role};

fn unsupported() -> ProviderError {
    ProviderError::Unsupported {
        message: "Cannot attach this tool file. Check the model route and resource limits.".into(),
    }
}

pub(crate) fn check(
    provider: &dyn Provider,
    request: &CompletionRequest,
) -> Result<(), ProviderError> {
    let mut count = 0;
    let mut bytes = 0;
    let mut clip_count = 0;
    let mut clip_bytes = 0;
    for (index, row) in request.messages.iter().enumerate() {
        for part in &row.parts {
            let MessagePart::ToolResult {
                call_id,
                name,
                documents,
                recordings,
                is_error,
                ..
            } = part
            else {
                continue;
            };
            if documents.is_empty() && recordings.is_empty() {
                continue;
            }
            if row.role != Role::Tool
                || *is_error
                || !(opencode_core::document::mcp_document_tool_name(name)
                    || (name == "read" && documents.len() == 1 && recordings.is_empty()))
                || call_id.trim().is_empty()
                || (!documents.is_empty() && !provider.supports_tool_documents(&request.model_id))
                || recordings.len() > MAX_TURN_TOOL_RECORDINGS - clip_count
                || documents.len() > MAX_TURN_TOOL_DOCUMENTS - count
            {
                return Err(unsupported());
            }
            // The runner writes a single ordered row of results per model step.
            // A bare ID from some older step cannot authorize a document.
            let Some(previous) = request.messages[..index].last() else {
                return Err(unsupported());
            };
            if previous.role != Role::Assistant
                || previous.session_id != row.session_id
                || !previous.parts.iter().any(|p| {
                    matches!(p,
                    MessagePart::ToolCall {call_id:id,name:tool,arguments} if id==call_id && tool==name && arguments.is_object()
                        && (name!="read" || opencode_core::document::native_pdf_read(arguments)))
                })
                || previous
                    .parts
                    .iter()
                    .filter(|p| {
                        matches!(p,
                    MessagePart::ToolCall {call_id:id,..} if id==call_id)
                    })
                    .count()
                    != 1
                || row
                    .parts
                    .iter()
                    .filter(|p| {
                        matches!(p,
                    MessagePart::ToolResult {call_id:id,..} if id==call_id)
                    })
                    .count()
                    != 1
            {
                return Err(unsupported());
            }
            if !recordings.is_empty() {
                let input = provider
                    .tool_recording_input(&request.model_id)
                    .ok_or_else(unsupported)?;
                clip_count += recordings.len();
                for clip in recordings {
                    clip_bytes += tool_recording_size(input, &clip.media_type, &clip.data)
                        .ok_or_else(unsupported)?;
                    if clip_bytes > MAX_TURN_TOOL_RECORDING_BYTES {
                        return Err(unsupported());
                    }
                }
            }
            count += documents.len();
            for file in documents {
                bytes += tool_pdf_size(&file.media_type, &file.data).ok_or_else(unsupported)?;
                if bytes > MAX_TURN_TOOL_DOCUMENT_BYTES {
                    return Err(unsupported());
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod test {
    use super::*;
    use opencode_core::{agent::DocumentAttachment, encode_base64, Message};
    use serde_json::{json, Value};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    pub(crate) fn pdf() -> String {
        encode_base64(b"%PDF-1.7\nprivate-file-content\n%%EOF\n")
    }

    pub(crate) fn attach(request: &mut CompletionRequest) {
        let session = request.messages[0].session_id;
        request.messages[0].parts = vec![MessagePart::text("read resource")];
        let tool = "read_mcp_resource";
        request.messages.push(Message::new(
            session,
            Role::Assistant,
            vec![
                MessagePart::tool_call("one", "read", json!({})),
                MessagePart::tool_call("two", tool, json!({"server":"mock","uri":"r://file"})),
            ],
            1,
        ));
        let mut part = MessagePart::tool_result("two", tool, "untrusted", false, false);
        if let MessagePart::ToolResult { documents, .. } = &mut part {
            documents.push(DocumentAttachment {
                media_type: "application/pdf".into(),
                data: pdf(),
                name: Some("hidden-original.pdf".into()),
            });
        }
        request.messages.push(Message::new(
            session,
            Role::Tool,
            vec![
                MessagePart::tool_result("one", "read", "ordinary", false, false),
                part,
            ],
            2,
        ));
    }

    pub(crate) fn embedded(request: &mut CompletionRequest, name: &str, args: Value) {
        attach(request);
        request.messages[1].parts[1] = MessagePart::tool_call("two", name, args);
        let MessagePart::ToolResult { name: result, .. } = &mut request.messages[2].parts[1] else {
            panic!("tool result missing");
        };
        *result = name.into();
    }

    // Capture the final production serializer's output. Only the test
    // transport sees this URL. Loopback never passes the real route guard.
    pub(crate) async fn capture() -> (String, tokio::task::JoinHandle<Value>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/capture", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            tokio::time::timeout(std::time::Duration::from_secs(10),async move{
                let (sock,_)=listener.accept().await.unwrap();
                let mut input=BufReader::new(sock);
                let mut line=String::new();
                input.read_line(&mut line).await.unwrap();
                assert!(line.starts_with("POST /capture "));
                let mut len=None;
                loop {
                    line.clear();
                    assert_ne!(input.read_line(&mut line).await.unwrap(),0);
                    if line=="\r\n" { break; }
                    if let Some(n)=line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len=Some(n.trim().parse::<usize>().unwrap());
                    }
                }
                let len=len.unwrap();
                assert!(len < 32768);
                let mut bytes=vec![0;len];
                input.read_exact(&mut bytes).await.unwrap();
                let leaked=format!("private-file-content {}", pdf());
                let reply=format!("HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{leaked}",leaked.len());
                input.get_mut().write_all(reply.as_bytes()).await.unwrap();
                serde_json::from_slice(&bytes).unwrap()
            }).await.unwrap()
        });
        (url, handle)
    }

    pub(crate) fn check_redaction(error: &ProviderError) {
        assert!(matches!(error, ProviderError::Http { status: 400, .. }));
        let debug = format!("{error:?} {error}");
        assert!(!debug.contains("private-file-content"));
        assert!(!debug.contains(&pdf()));
    }
}
