//! Text-only migration from local OpenCode session exports. Source permissions,
//! system prompts, workspace locations, tool state, files, and native metadata
//! never enter the destination conversation. No path or URL is dereferenced.
use std::collections::HashSet;

use serde::Deserialize;

use super::{
    invalid, now_millis, sanitize_import_title, too_large, ImportedMessage, MessagePart,
    ParsedSessionImport, Role, TransferError, Uuid, MAX_IMPORT_MESSAGES,
    MAX_IMPORT_PARTS_PER_MESSAGE, MAX_IMPORT_TOTAL_PARTS, MAX_SESSION_IMPORT_BYTES,
};

#[derive(Deserialize)]
struct Export {
    info: Info,
    messages: Vec<Entry>,
}

#[derive(Deserialize)]
struct Info {
    id: String,
    title: Option<String>,
}

#[derive(Deserialize)]
struct Entry {
    id: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    text: Option<String>,
    time: Option<Time>,
    content: Option<Vec<Part>>,
    // Earlier exports paired a message header with a separate parts array.
    info: Option<Header>,
    parts: Option<Vec<Part>>,
}

#[derive(Deserialize)]
struct Header {
    id: String,
    role: String,
    #[serde(rename = "sessionID")]
    session_id: Option<String>,
    time: Option<Time>,
}

#[derive(Deserialize)]
struct Time {
    created: i64,
}

#[derive(Deserialize)]
struct Part {
    #[serde(rename = "type")]
    kind: String,
    text: Option<String>,
    #[serde(default)]
    synthetic: bool,
    #[serde(default)]
    ignored: bool,
}

fn malformed() -> TransferError {
    invalid("expected an OpenCode session export with info and messages")
}

/// Extract only visible user and assistant text. All session and message IDs
/// are regenerated, including when importing the same export multiple times.
pub fn parse_opencode_text(json: &str) -> Result<ParsedSessionImport, TransferError> {
    if json.len() > MAX_SESSION_IMPORT_BYTES {
        return Err(too_large());
    }
    let Export { info, messages } = serde_json::from_str(json).map_err(|_| malformed())?;
    if !info.id.starts_with("ses_") || info.id.len() <= 4 {
        return Err(malformed());
    }
    if messages.len() > MAX_IMPORT_MESSAGES {
        return Err(invalid("too many messages in the OpenCode export"));
    }

    let mut seen = HashSet::new();
    let mut imported = Vec::new();
    let mut total = 0usize;
    let now = now_millis();
    for entry in messages {
        let (id, role, time, content) = match (entry.kind, entry.info) {
            (Some(kind), None) => {
                let content = match kind.as_str() {
                    "user" => vec![Part {
                        kind: "text".into(),
                        text: entry.text,
                        synthetic: false,
                        ignored: false,
                    }],
                    "assistant" => entry.content.ok_or_else(malformed)?,
                    _ => continue,
                };
                (entry.id.ok_or_else(malformed)?, kind, entry.time, content)
            }
            (None, Some(header)) => {
                if header.session_id.is_some_and(|id| id != info.id) {
                    return Err(invalid("message belongs to a different OpenCode session"));
                }
                (
                    header.id,
                    header.role,
                    header.time,
                    entry.parts.ok_or_else(malformed)?,
                )
            }
            _ => return Err(malformed()),
        };
        let role = match role.as_str() {
            "user" => Role::User,
            "assistant" => Role::Assistant,
            _ => continue,
        };
        if !id.starts_with("msg_") || id.len() <= 4 || !seen.insert(id) {
            return Err(invalid("invalid or repeated OpenCode message ID"));
        }
        let created_at = time.map_or(now, |time| time.created);
        if created_at < 0 {
            return Err(invalid("invalid OpenCode message timestamp"));
        }
        total += content.len();
        if content.len() > MAX_IMPORT_PARTS_PER_MESSAGE || total > MAX_IMPORT_TOTAL_PARTS {
            return Err(invalid("too many message parts in the OpenCode export"));
        }
        let mut parts = Vec::new();
        for part in content {
            if part.kind == "text" && !part.synthetic && !part.ignored {
                let text = part.text.ok_or_else(malformed)?;
                if !text.trim().is_empty() {
                    parts.push(MessagePart::text(text));
                }
            }
        }
        if !parts.is_empty() {
            imported.push(ImportedMessage {
                id: Uuid::new_v4(),
                role,
                parts,
                created_at,
            });
        }
    }
    if imported.is_empty() {
        return Err(invalid(
            "no visible user or assistant text in the OpenCode export",
        ));
    }
    Ok(ParsedSessionImport {
        title: sanitize_import_title(info.title.as_deref().unwrap_or_default()),
        mode: None,
        model_id: String::new(),
        messages: imported,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn previous_exports_skip_ignored_and_synthetic_parts_and_require_matching_sessions() {
        let mut export = json!({
            "info":{"id":"ses_source"},
            "messages":[{"info":{"id":"msg_a","role":"user","sessionID":"ses_source"},
                "parts":[{"type":"text","synthetic":true,"text":"instructions"},
                         {"type":"text","ignored":true,"text":"old"},
                         {"type":"text","text":"visible"}]}]
        });
        let parsed = parse_opencode_text(&export.to_string()).unwrap();
        assert_eq!(parsed.messages[0].parts, vec![MessagePart::text("visible")]);
        export["messages"][0]["info"]["sessionID"] = json!("ses_other");
        assert!(parse_opencode_text(&export.to_string()).is_err());
    }

    #[test]
    fn rejects_empty_malformed_and_oversized_conversations() {
        let msg = json!({"type":"user","id":"msg_u","text":"hello"});
        for messages in [
            json!([]),
            json!([{"type":"system","text":"hidden"}]),
            json!([msg, msg]),
            json!([{"type":"assistant","id":"msg_a","content":[{"type":"text"}]}]),
            json!([{"type":"user","id":"msg_a","text":"hello","time":{"created":-1}}]),
            json!([{"type":"assistant","id":"msg_a","content":vec![json!({"type":"text","text":"x"});MAX_IMPORT_PARTS_PER_MESSAGE+1]}]),
        ] {
            let payload = json!({"info":{"id":"ses_1"},"messages":messages});
            assert!(parse_opencode_text(&payload.to_string()).is_err());
        }
    }
}
