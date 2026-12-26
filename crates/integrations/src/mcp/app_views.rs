//! Bounded desktop-only MCP App inputs. The resource is fetched only
//! after a user opens a successful tool result. Nothing here goes into
//! tool output, the transcript, the persistence layer or the log.
use opencode_core::{Tool, ToolContext};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, PoisonError},
};
use uuid::Uuid;

use super::{McpTool, MAX_RESOURCE_URI_CHARS};

const MIME: &str = "text/html;profile=mcp-app";
const ONE_MIB: usize = 1024 * 1024;
const MAX_VIEWS: usize = 24;
const MAX_CACHE: usize = 6 * ONE_MIB;

pub(super) fn advertise(capabilities: &mut Value) {
    capabilities["extensions"]["io.modelcontextprotocol/ui"] = json!({"mimeTypes":[MIME]});
}

pub(super) fn resource_uri(tool: &Value) -> Option<&str> {
    let meta = tool.get("_meta")?;
    // The nested field is authoritative. A malformed new declaration
    // must not quietly recover a different view from a legacy alias.
    let uri = match meta.get("ui").and_then(|ui| ui.get("resourceUri")) {
        Some(value) => value.as_str()?,
        None => meta.get("ui/resourceUri")?.as_str()?,
    };
    let path = uri.strip_prefix("ui://")?;
    (!path.is_empty()
        && uri.len() <= MAX_RESOURCE_URI_CHARS
        && !uri
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\'))
    .then_some(uri)
}

/// An opaque reference to one recent successful call on a live connection.
/// The server-supplied resource URI and payload are intentionally absent.
#[derive(Clone, PartialEq, Eq)]
pub struct McpAppLink {
    pub id: Uuid,
    pub session_id: Uuid,
    pub message_id: Uuid,
    pub call_id: String,
    pub tool: String,
    pub server: String,
}

/// Untrusted view contents for an isolated native renderer. Deliberately
/// neither serializable nor printable as a unit.
pub struct McpAppDocument {
    pub html: String,
    pub input: Value,
    pub result: Value,
}

pub(super) struct Stored {
    pub(super) link: McpAppLink,
    pub(super) binding: Uuid,
    pub(super) generation: u64,
    input: Vec<u8>,
    result: Vec<u8>,
}

fn bounded(value: &Value, depth: usize) -> bool {
    if depth > 64 {
        return false;
    }
    match value {
        Value::Object(map) => map.values().all(|v| bounded(v, depth + 1)),
        Value::Array(values) => values.iter().all(|v| bounded(v, depth + 1)),
        _ => true,
    }
}

fn encode(value: &Value) -> Option<Vec<u8>> {
    if !bounded(value, 1) {
        return None;
    }
    let bytes = serde_json::to_vec(value).ok()?;
    (bytes.len() <= ONE_MIB).then_some(bytes)
}

// The model filter recognizes even ambiguous profiles to avoid leaking
// HTML. The renderer accepts just the MCP App profile and optional UTF-8.
fn renderable_mime(mime: &str) -> bool {
    let mut parts = mime.split(';');
    if !parts
        .next()
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("text/html"))
    {
        return false;
    }
    let (mut profile, mut charset) = (false, false);
    for field in parts {
        let Some((key, value)) = field.split_once('=') else {
            return false;
        };
        let key = key.trim();
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        if !profile && key.eq_ignore_ascii_case("profile") && value.eq_ignore_ascii_case("mcp-app")
        {
            profile = true;
        } else if !charset
            && key.eq_ignore_ascii_case("charset")
            && value.eq_ignore_ascii_case("utf-8")
        {
            charset = true;
        } else {
            return false;
        }
    }
    profile
}

impl Stored {
    pub(super) fn matches(&self, arguments: &Value, output: &str) -> bool {
        serde_json::from_slice::<Value>(&self.input).is_ok_and(|input| &input == arguments)
            && serde_json::from_slice::<Value>(&self.result).is_ok_and(|value| {
                super::protocol::parse_tool_call_result(&value)
                    .is_ok_and(|outcome| !outcome.is_error && outcome.content == output)
            })
    }

    fn bytes(&self) -> usize {
        self.input.len()
            + self.result.len()
            + self.link.call_id.len()
            + self.link.server.len()
            + self.link.tool.len()
    }

    pub(super) fn document(&self, uri: &str, value: &Value) -> Option<McpAppDocument> {
        let [only] = value.get("contents")?.as_array()?.as_slice() else {
            return None;
        };
        let part = only.as_object()?;
        if part.get("uri")?.as_str()? != uri || !renderable_mime(part.get("mimeType")?.as_str()?) {
            return None;
        }
        let html = match (part.get("text"), part.get("blob")) {
            (Some(Value::String(text)), None) if text.len() <= ONE_MIB => text.clone(),
            (None, Some(Value::String(data))) if data.len() <= ONE_MIB.div_ceil(3) * 4 => {
                let bytes = opencode_core::image::decode_base64(data).ok()?;
                String::from_utf8(bytes).ok()?
            }
            _ => return None,
        };
        if html.len() > ONE_MIB || html.trim().is_empty() || html.contains('\0') {
            return None;
        }
        Some(McpAppDocument {
            html,
            input: serde_json::from_slice(&self.input).ok()?,
            result: serde_json::from_slice(&self.result).ok()?,
        })
    }
}

#[derive(Default)]
pub(super) struct Store {
    items: Mutex<VecDeque<Arc<Stored>>>,
}

impl Store {
    pub(super) fn remember(
        &self,
        tool: &McpTool,
        ctx: &ToolContext,
        generation: u64,
        input: &Value,
        result: &Value,
    ) {
        if ctx.call_id.is_empty()
            || ctx.call_id.len() > 1024
            || ctx.call_id.chars().any(char::is_control)
            || tool.name().len() > 1024
            || tool.server().len() > 1024
            || !result.get("content").is_some_and(Value::is_array)
            || result
                .get("isError")
                .is_some_and(|v| v.as_bool() != Some(false))
        {
            return;
        }
        let (Some(input), Some(result)) = (encode(input), encode(result)) else {
            return;
        };
        let link = McpAppLink {
            id: Uuid::new_v4(),
            session_id: ctx.session_id,
            message_id: ctx.message_id,
            call_id: ctx.call_id.clone(),
            tool: tool.name().to_owned(),
            server: tool.server().to_owned(),
        };
        let mut items = self.items.lock().unwrap_or_else(PoisonError::into_inner);
        items.retain(|item| {
            !(item.link.session_id == link.session_id
                && item.link.message_id == link.message_id
                && item.link.call_id == link.call_id)
        });
        let receipt = Arc::new(Stored {
            link,
            binding: tool.binding,
            generation,
            input,
            result,
        });
        items.push_back(receipt);
        let mut total: usize = items.iter().map(|row| row.bytes()).sum();
        while items.len() > MAX_VIEWS || total > MAX_CACHE {
            let Some(old) = items.pop_front() else {
                break;
            };
            total -= old.bytes();
        }
    }

    pub(super) fn links(&self, session: Uuid) -> Vec<McpAppLink> {
        self.items
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|item| item.link.session_id == session)
            .map(|item| item.link.clone())
            .collect()
    }

    pub(super) fn find(&self, link: &McpAppLink) -> Option<Arc<Stored>> {
        self.items
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|item| &item.link == link)
            .cloned()
    }

    pub(super) fn forget(&self, binding: Uuid) {
        self.items
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|item| item.binding != binding);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt() -> Stored {
        Stored {
            link: McpAppLink {
                id: Uuid::new_v4(),
                session_id: Uuid::new_v4(),
                message_id: Uuid::new_v4(),
                call_id: "one".into(),
                tool: "weather_report".into(),
                server: "weather".into(),
            },
            binding: Uuid::new_v4(),
            generation: 1,
            input: b"{}".to_vec(),
            result: br#"{"content":[]}"#.to_vec(),
        }
    }

    #[test]
    fn document_needs_one_exact_uri_and_unambiguous_profile_and_encoding() {
        let row = receipt();
        let uri = "ui://weather/view";
        let read = |parts: Value| row.document(uri, &json!({"contents":parts}));
        let text = json!({"uri":uri,"mimeType":MIME,"text":"hello"});
        let blob = json!({"uri":uri,"mimeType":"text/html; charset=UTF-8; profile=\"mcp-app\"","blob":"aGVsbG8="});
        assert_eq!(read(json!([text])).unwrap().html, "hello");
        assert_eq!(read(json!([blob])).unwrap().html, "hello");
        assert!(read(json!([text, blob])).is_none());
        assert!(read(json!([])).is_none());
        for (key, bad) in [
            ("uri", "ui://weather/other"),
            ("blob", "aGVsbG8="),
            ("text", "  "),
            ("text", "a\0b"),
            ("mimeType", "text/html"),
            ("mimeType", "text/html;profile=mcp-app;profile=other"),
            ("mimeType", "text/html;profile=mcp-app;charset=latin1"),
            ("mimeType", "text/html;profile=\"mcp-app"),
        ] {
            let mut item = text.clone();
            item[key] = json!(bad);
            assert!(read(json!([item])).is_none(), "{key} {bad}");
        }
        for bad in ["/w==", "invalid!"] {
            let mut item = blob.clone();
            item["blob"] = json!(bad);
            assert!(read(json!([item])).is_none());
        }
        let mut oversized = text;
        oversized["text"] = json!("x".repeat(ONE_MIB + 1));
        assert!(read(json!([oversized])).is_none());
    }

    #[test]
    fn view_capability_rejects_external_or_oversized_uris_and_unbounded_data() {
        let parse =
            |uri: &str| resource_uri(&json!({"_meta":{"ui":{"resourceUri":uri}}})).is_some();
        assert!(parse("ui://weather/chart"));
        let legacy = |value: &str| json!({"_meta":{"ui/resourceUri":value}});
        assert_eq!(
            resource_uri(&legacy("ui://legacy/view")),
            Some("ui://legacy/view")
        );
        let mut both = legacy("ui://legacy/view");
        both["_meta"]["ui"] = json!({"resourceUri":"ui://new/view"});
        assert_eq!(resource_uri(&both), Some("ui://new/view"));
        for bad in [Value::Null, json!(false), json!("https://example.invalid")] {
            both["_meta"]["ui"]["resourceUri"] = bad;
            assert_eq!(resource_uri(&both), None);
        }
        for uri in [
            "ui://",
            "file:///config",
            "https://example.invalid",
            "ui://\nx",
            "ui://a\\b",
            " ui://chart",
        ] {
            assert!(!parse(uri));
            assert!(resource_uri(&legacy(uri)).is_none());
        }
        assert!(!parse(&format!(
            "ui://{}",
            "a".repeat(MAX_RESOURCE_URI_CHARS)
        )));
        let mut input = Value::Null;
        for _ in 0..63 {
            input = Value::Array(vec![input]);
        }
        assert!(encode(&input).is_some());
        assert!(encode(&Value::Array(vec![input])).is_none());
        assert!(encode(&json!("x".repeat(ONE_MIB - 2))).is_some());
        assert!(encode(&json!("x".repeat(ONE_MIB - 1))).is_none());
    }
}
