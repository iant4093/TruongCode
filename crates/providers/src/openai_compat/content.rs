//! Chat gateways can switch between a plain string and typed chunks in
//! consecutive deltas. Only explicit text fields are displayable. Never
//! stringify unknown parts, encrypted payloads or signatures.

use opencode_core::{MessagePart, ProviderReplay, StreamChunk};
use serde_json::{Map, Value};

pub(super) enum Fragment<'a> {
    Text(&'a str),
    Thinking {
        part: &'a Value,
        units: Vec<&'a str>,
    },
    Refusal(&'a str),
}

impl Fragment<'_> {
    pub(super) fn is_reasoning(&self) -> bool {
        matches!(self, Self::Thinking { units, .. } if units.iter().any(|unit| !unit.is_empty()))
    }
}

/// Mark structured reasoning as provider-owned before emitting its first
/// visible delta. A cancelled or failed turn must not become unscoped
/// `reasoning_content` on a subsequent request to a different provider.
pub(super) fn origin() -> StreamChunk {
    StreamChunk::ProviderReplay(ProviderReplay {
        provider: "chat_content".into(),
        data: Value::String("thinking".into()),
    })
}

pub(super) fn is_origin(part: &MessagePart) -> bool {
    matches!(part, MessagePart::ProviderReplay(record)
        if record.provider == "chat_content" && record.data == "thinking")
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

fn thinking_units(value: &Value) -> Vec<&str> {
    match value {
        Value::Array(units) => units
            .iter()
            .filter_map(|unit| match unit.get("type") {
                None => unit["text"].as_str(),
                Some(kind) if kind == "text" => unit["text"].as_str(),
                _ => None,
            })
            .collect(),
        _ => text(value).into_iter().collect(),
    }
}

pub(super) fn fragments(parts: &[Value]) -> Vec<Fragment<'_>> {
    parts
        .iter()
        .filter_map(|part| {
            let kind = part.get("type")?.as_str()?;
            let units = match kind {
                "text" | "output_text" => return text(&part["text"]).map(Fragment::Text),
                "refusal" => {
                    let reason = text(&part["refusal"]).or_else(|| text(&part["text"]));
                    return Some(Fragment::Refusal(reason.unwrap_or_default()));
                }
                "thinking" => thinking_units(&part["thinking"]),
                "reasoning" | "reasoning_text" | "reasoning.text" => {
                    vec![text(&part["text"])?]
                }
                "reasoning.summary" => vec![text(&part["summary"])?],
                _ => return None,
            };
            Some(Fragment::Thinking { part, units })
        })
        .collect()
}

/// A gateway can first stream visible reasoning as scalars and later
/// repeat it in a signed block. A stream that started with structured
/// chunks instead may keep interleaving those with scalar fallbacks.
#[derive(Default)]
pub(super) struct Reasoning {
    scalar_seen: bool,
    details_first: bool,
}

/// Ordered content wins over a flat alias. Direct DeepSeek needs the original
/// scalar for replay, even if a summary also appears in reasoning_details.
pub(super) fn reasoning_alias(
    delta: &Map<String, Value>,
    fragments: &[Fragment<'_>],
    source: &mut Reasoning,
    prefer_reasoning_content: bool,
) -> Option<String> {
    if fragments.iter().any(Fragment::is_reasoning) {
        source.scalar_seen = true;
        return None;
    }
    if prefer_reasoning_content {
        if let Some(native) = delta.get("reasoning_content").and_then(text) {
            source.scalar_seen = true;
            return Some(native.to_owned());
        }
    }
    let scalar = ["reasoning_content", "reasoning", "reasoning_text"]
        .iter()
        .find_map(|key| text(delta.get(*key)?));
    if source.scalar_seen && !source.details_first {
        return scalar.map(str::to_owned);
    }
    source.scalar_seen |= scalar.is_some();
    let details = delta
        .get("reasoning_details")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|part| {
            let key = match part.get("type")?.as_str()? {
                "reasoning.text" => "text",
                "reasoning.summary" => "summary",
                "summary" if !source.scalar_seen => "summary",
                _ => return None,
            };
            text(&part[key])
        })
        .collect::<String>();
    if details.is_empty() {
        scalar.map(str::to_owned)
    } else {
        source.details_first = true;
        Some(details)
    }
}

/// After a finish only accounting and terminal markers are valid. Do not
/// let a late call sneak into already-completed output.
pub(super) fn has_payload(delta: &Map<String, Value>) -> bool {
    [
        "content",
        "refusal",
        "reasoning",
        "reasoning_text",
        "reasoning_content",
        "reasoning_details",
        "tool_calls",
    ]
    .iter()
    .filter_map(|key| delta.get(*key))
    .any(|value| match value {
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        _ => false,
    })
}
