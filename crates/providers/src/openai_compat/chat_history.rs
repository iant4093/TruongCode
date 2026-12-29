//! Normalize only outgoing Chat history. Private replay always checks the
//! original conversation, including messages omitted from a wire request.
use super::{ChatWire, Message, MessagePart, Role, WireContent, WireContentPart, WireMessage};

/// An empty-answer continuation can follow a billed, thought-only step.
/// Check the typed parts before lowering would discard provenance.
pub(super) fn inert_assistant(message: &Message) -> bool {
    message.role == Role::Assistant
        && message.parts.iter().all(|part| match part {
            MessagePart::Text { text } => text.trim().is_empty(),
            MessagePart::Reasoning {
                signature: None, ..
            }
            | MessagePart::StepMeta { .. } => true,
            _ => false,
        })
}

fn alternating(model: &str, endpoint: &str, wire: Option<ChatWire<'_>>) -> bool {
    let Some(slug) = model.rsplit('/').next() else {
        return false;
    };
    let name = slug.to_ascii_lowercase();
    let family = name.split(['-', ':', '_', '.']).next().unwrap_or_default();
    if !matches!(
        family,
        "codestral" | "devstral" | "mistral" | "mixtral" | "pixtral"
    ) {
        return false;
    }
    match wire {
        Some(ChatWire::Mistral(_) | ChatWire::OpenRouter(_)) => true,
        // Local servers use the model's own chat template. An unrelated
        // remote gateway may have its own projection for identical IDs.
        None => reqwest::Url::parse(endpoint)
            .is_ok_and(|url| matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))),
        _ => false,
    }
}

fn ordinary_user(row: &WireMessage) -> bool {
    row.role == "user"
        && row.tool_calls.is_empty()
        && row.tool_call_id.is_none()
        && row.reasoning_content.is_none()
        && row.router.is_none()
        && matches!(
            row.content,
            Some(WireContent::Parts(_) | WireContent::Text(_))
        )
}

fn merge(left: &mut WireMessage, right: &mut WireMessage) -> bool {
    match (&mut left.content, &mut right.content) {
        (Some(WireContent::Text(a)), Some(WireContent::Text(b))) => {
            a.push('\n');
            a.push_str(b);
        }
        (Some(WireContent::Parts(a)), Some(WireContent::Text(b))) => {
            a.push(WireContentPart::Text {
                text: std::mem::take(b),
            });
        }
        (Some(WireContent::Text(a)), Some(WireContent::Parts(b))) => {
            let mut parts = Vec::with_capacity(1 + b.len());
            parts.push(WireContentPart::Text {
                text: std::mem::take(a),
            });
            parts.append(b);
            left.content = Some(WireContent::Parts(parts));
        }
        (Some(WireContent::Parts(a)), Some(WireContent::Parts(b))) => a.append(b),
        _ => return false,
    }
    true
}

pub(super) fn normalize(
    rows: &mut Vec<WireMessage>,
    endpoint: &str,
    model: &str,
    wire: Option<ChatWire<'_>>,
) {
    if !alternating(model, endpoint, wire) {
        return;
    }
    let mut result: Vec<WireMessage> = Vec::with_capacity(rows.len());
    for mut row in std::mem::take(rows) {
        if ordinary_user(&row) {
            if let Some(previous) = result.last_mut() {
                if ordinary_user(previous) && merge(previous, &mut row) {
                    continue;
                }
                // Keep an entire tool batch contiguous. The native multipart
                // Mistral result already carries its own attachments, outside
                // the text-template path. Never turn it into a user image.
                if previous.role == "tool" && matches!(previous.content, Some(WireContent::Text(_)))
                {
                    result.push(WireMessage {
                        role: "assistant",
                        content: Some(WireContent::Text("Tool results received.".into())),
                        reasoning_content: None,
                        router: None,
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    });
                }
            }
        }
        result.push(row);
    }
    *rows = result;
}
