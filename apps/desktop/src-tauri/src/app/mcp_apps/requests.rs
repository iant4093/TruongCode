//! Only typed proposals cross from the isolated preview into the workbench.
//! Never keep the original RPC object, resource, metadata or server markup.
use super::super::chat_image::checked_raster;
use crate::attachments::AttachmentInput;
use opencode_core::image::{decode_base64, encode_base64};
use serde_json::Value;

const IMAGE_BYTES: usize = 1024 * 1024;
const MESSAGE_BYTES: usize = 64 * 1024;
const CONTEXT_BYTES: usize = 32 * 1024;
const MAX_BLOCKS: usize = 64;

pub(super) enum Proposal {
    Message {
        text: String,
        images: Vec<AttachmentInput>,
    },
    Context(Option<String>),
}

// Drop invisible text direction overrides and Unicode tags. Preserve
// genuine joiners, combining marks, whitespace and emoji sequences.
fn printable(c: char) -> bool {
    !c.is_control()
        && !matches!(c,
        '\u{00ad}' | '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' |
        '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' |
        '\u{e0000}'..='\u{e007f}')
}

fn text(input: &str) -> String {
    input
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|&c| matches!(c, '\t' | '\n') || printable(c))
        .collect()
}

// Structured content must remain valid JSON. Escape formatting characters
// instead of silently merging two distinct keys by stripping them.
fn structured(value: &Value) -> Option<String> {
    let json = serde_json::to_string(value).ok()?;
    if json.len() > CONTEXT_BYTES {
        return None;
    }
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if printable(c) {
            out.push(c);
        } else {
            use std::fmt::Write;
            for unit in c.encode_utf16(&mut [0; 2]) {
                write!(&mut out, "\\u{unit:04x}").ok()?;
            }
        }
        if out.len() > CONTEXT_BYTES {
            return None;
        }
    }
    Some(out)
}

fn context(params: &Value) -> Option<Proposal> {
    if params.is_null() {
        return Some(Proposal::Context(None));
    }
    let fields = params.as_object()?;
    let mut parts = Vec::new();
    let mut bytes: usize = 0;
    if let Some(raw) = fields.get("content").filter(|v| !v.is_null()) {
        let blocks = raw.as_array()?;
        if blocks.len() > MAX_BLOCKS {
            return None;
        }
        for block in blocks {
            if block.get("type")?.as_str()? != "text" {
                return None;
            }
            let value = block.get("text")?.as_str()?;
            bytes = bytes.checked_add(value.len())?;
            if bytes > CONTEXT_BYTES {
                return None;
            }
            let value = text(value);
            if !value.trim().is_empty() {
                parts.push(value);
            }
        }
    }
    if let Some(raw) = fields.get("structuredContent").filter(|v| !v.is_null()) {
        if !raw.as_object()?.is_empty() {
            parts.push(format!("Structured content (JSON)\n{}", structured(raw)?));
        }
    }
    let body = parts.join("\n\n");
    (body.len() <= CONTEXT_BYTES).then(|| Proposal::Context((!body.is_empty()).then_some(body)))
}

fn message(params: &Value) -> Option<Proposal> {
    if params.get("role")?.as_str()? != "user" {
        return None;
    }
    let blocks = match params.get("content")? {
        Value::Array(blocks) => blocks.as_slice(),
        single @ Value::Object(_) => std::slice::from_ref(single),
        _ => return None,
    };
    if blocks.len() > MAX_BLOCKS {
        return None;
    }
    let mut parts = Vec::new();
    let mut bytes: usize = 0;
    let mut images = Vec::new();
    let mut remaining = IMAGE_BYTES;
    for block in blocks {
        match block.get("type")?.as_str()? {
            "text" => {
                let value = block.get("text")?.as_str()?;
                bytes = bytes.checked_add(value.len())?;
                if bytes > MESSAGE_BYTES {
                    return None;
                }
                parts.push(text(value));
            }
            "image" => {
                if images.len() >= 4 {
                    return None;
                }
                let media_type = block
                    .get("mimeType")?
                    .as_str()?
                    .split(';')
                    .next()?
                    .trim()
                    .to_ascii_lowercase();
                let data = block.get("data")?.as_str()?.trim();
                if data.is_empty() || data.len() > remaining.div_ceil(3) * 4 {
                    return None;
                }
                let decoded = decode_base64(data).ok()?;
                remaining = remaining.checked_sub(decoded.len())?;
                let ext = checked_raster(&media_type, &decoded)?;
                images.push(AttachmentInput {
                    media_type,
                    name: Some(format!("MCP image {}.{ext}", images.len() + 1)),
                    data: encode_base64(&decoded),
                });
            }
            _ => return None,
        }
    }
    let body = parts.join("\n\n");
    if body.len() > MESSAGE_BYTES {
        return None;
    }
    let text = body.trim().to_owned();
    if text.is_empty() && images.is_empty() {
        return None;
    }
    Some(Proposal::Message { text, images })
}

pub(super) fn parse(method: &str, params: &Value) -> Option<Proposal> {
    match method {
        "ui/message" => message(params),
        "ui/update-model-context" => context(params),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    #[test]
    fn accepts_only_visible_user_content_and_canonical_raster_images() {
        let block = json!({"type":"text","text":"  🌷\r\nHello\u{202e}\u{200b}\u{e0020}!\tA  "});
        let raster = json!({"type":"image","data":PNG,"mimeType":"IMAGE/png; ignored=true","name":"app/path"});
        let single = json!({"role":"user","content":block});
        let Some(Proposal::Message { text, images }) = parse("ui/message", &single) else {
            panic!()
        };
        assert_eq!(text, "🌷\nHello!\tA");
        assert!(images.is_empty());
        let multiple =
            json!({"role":"user","content":[raster,block,{"type":"text","text":"second"}]});
        let Some(Proposal::Message { text, images }) = parse("ui/message", &multiple) else {
            panic!()
        };
        assert_eq!(text, "🌷\nHello!\tA  \n\nsecond");
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].data, PNG);
        assert_eq!(images[0].name.as_deref(), Some("MCP image 1.png"));
        assert_eq!(images[0].media_type, "image/png");
        assert!(crate::attachments::validate_attachments(&images).is_ok());
        assert!(parse(
            "ui/message",
            &json!({"role":"user","content":vec![raster.clone();4]})
        )
        .is_some());
        assert!(parse(
            "ui/message",
            &json!({"role":"user","content":vec![raster;5]})
        )
        .is_none());
    }

    #[test]
    fn refuses_other_roles_unsupported_blocks_invalid_images_and_oversize_messages() {
        let content = json!([{"type":"text","text":"visible"}]);
        for role in ["assistant", "system", "tool", "developer", "User"] {
            assert!(parse("ui/message", &json!({"role":role,"content":content})).is_none());
        }
        assert!(parse("tools/call", &json!({"role":"user","content":content})).is_none());
        for bad in [
            json!([]),
            json!("hello"),
            json!({"type":"text","text":"\u{202e}\u{0000} "}),
            json!({"type":"text","text":"é".repeat(MESSAGE_BYTES/2+1)}),
            json!({"type":"resource","uri":"file:///example"}),
            json!({"type":"audio","data":PNG}),
            json!([{"type":"text","text":"valid"},{"type":"image","mimeType":"image/svg+xml","data":PNG}]),
            json!({"type":"image","mimeType":"image/png","data":"iVBORw0KGgo="}),
            json!({"type":"image","mimeType":"image/jpeg","data":PNG}),
            json!({"type":"image","mimeType":"image/png","data":"a".repeat(IMAGE_BYTES*2)}),
        ] {
            assert!(parse("ui/message", &json!({"role":"user","content":bad})).is_none());
        }
    }

    #[test]
    fn context_can_replace_or_clear_but_never_accepts_unreviewable_content() {
        for empty in [
            Value::Null,
            json!({}),
            json!({"content":[],"structuredContent":{}}),
        ] {
            assert!(matches!(
                parse("ui/update-model-context", &empty),
                Some(Proposal::Context(None))
            ));
        }
        let structured = json!({"key":1,"k\u{202e}ey":2,"nested":{"field":"\u{e0041}"}});
        let data = json!({"content":[{"type":"text","text":"Selection\u{202a}"}],"structuredContent":structured});
        let Some(Proposal::Context(Some(body))) = parse("ui/update-model-context", &data) else {
            panic!()
        };
        assert!(!body.contains(['\u{202e}', '\u{e0041}']));
        let encoded = body
            .strip_prefix("Selection\n\nStructured content (JSON)\n")
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(encoded).unwrap(), structured);
        for bad in [
            json!({"structuredContent":[]}),
            json!({"content":"value"}),
            json!({"content":[{"type":"image","data":PNG,"mimeType":"image/png"}]}),
            json!({"content":[{"type":"text","text":"a".repeat(CONTEXT_BYTES)}],"structuredContent":{"x":1}}),
            json!({"structuredContent":{"a":"a".repeat(CONTEXT_BYTES)}}),
            json!({"content":vec![json!({"type":"text","text":"a"}); MAX_BLOCKS+1]}),
        ] {
            assert!(parse("ui/update-model-context", &bad).is_none());
        }
    }
}
