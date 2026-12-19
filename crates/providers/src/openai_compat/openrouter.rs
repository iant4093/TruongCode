//! OpenRouter Chat uses a nested reasoning object and assistant
//! `reasoning_details` for encrypted and signed tool continuations.
//! <https://openrouter.ai/docs/guides/best-practices/reasoning-tokens>

use super::{
    routes::{Binding, Transcript, MAX_PARTS},
    CompletionRequest, Message, MessagePart, StreamChunk,
};
use serde::Serialize;
use serde_json::{json, Value};

const ENDPOINT: &str = "https://openrouter.ai/api/v1/chat/completions";
const PROVIDER: &str = "openrouter_chat";

pub(super) struct Scope(Option<Binding>);

impl Scope {
    pub(super) fn new(provider: &str, endpoint: &str, model: &str, key: &str) -> Option<Self> {
        if provider != "openrouter" || endpoint != ENDPOINT || model.trim().is_empty() {
            return None;
        }
        // A router or moving alias can choose a different upstream model on
        // each turn. Keep the normal request controls, with no private replay.
        let fixed = !model.starts_with("openrouter/") && !model.starts_with('~');
        Some(Self(fixed.then(|| {
            Binding::new(
                "TruongCode OpenRouter reasoning details key v1",
                provider,
                endpoint,
                model,
                key,
            )
        })))
    }

    pub(super) fn bind(&mut self, request: &CompletionRequest) {
        if let Some(binding) = &mut self.0 {
            binding.bind(request);
        }
    }

    pub(super) fn restore(&self, previous: &Message, message: &Message) -> Option<History> {
        let (parts, records) = self.0.as_ref()?.restore(PROVIDER, previous, message)?;
        let reasoning = parts
            .iter()
            .filter_map(|part| match part {
                MessagePart::Reasoning {
                    text,
                    signature: None,
                } => Some(text.as_str()),
                _ => None,
            })
            .collect::<String>();
        let mut details = Vec::with_capacity(records.len());
        for record in records {
            let mut detail = record.clone();
            if let Some(field) = text_field(record) {
                if let Some(range) = record.get(field) {
                    let start = usize::try_from(range[0].as_u64()?).ok()?;
                    let end = usize::try_from(range[1].as_u64()?).ok()?;
                    detail[field] = reasoning.get(start..end)?.into();
                }
            }
            details.push(detail);
        }
        Some(History {
            reasoning,
            reasoning_details: details,
        })
    }
}

#[derive(Serialize)]
pub(super) struct History {
    #[serde(skip_serializing_if = "String::is_empty")]
    reasoning: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reasoning_details: Vec<Value>,
}

fn text_field(detail: &Value) -> Option<&'static str> {
    match detail["type"].as_str()? {
        "reasoning.text" => Some("text"),
        "reasoning.summary" => Some("summary"),
        _ => None,
    }
}

pub(super) struct Capture {
    transcript: Transcript,
    details: Vec<Value>,
    visible_bytes: usize,
}

impl Capture {
    pub(super) fn new(scope: Scope) -> Option<Self> {
        Some(Self {
            transcript: Transcript::new(scope.0?)?,
            details: Vec::new(),
            visible_bytes: 0,
        })
    }

    pub(super) fn observe(&mut self, chunk: &StreamChunk) -> Option<()> {
        self.transcript.observe(chunk)?;
        if let StreamChunk::ReasoningDelta(delta) = chunk {
            self.visible_bytes = self.visible_bytes.checked_add(delta.len())?;
        }
        Some(())
    }

    /// Store only byte ranges into displayed reasoning, and never expose
    /// opaque data, signatures, IDs or the native descriptors as deltas.
    pub(super) fn details(&mut self, details: &Value, visible: &str) -> Option<()> {
        let mut offset = self.visible_bytes;
        let mut rest = visible;
        for source in details.as_array()? {
            let field = text_field(source);
            if field.is_none()
                && (source["type"] != "reasoning.encrypted" || source["data"].as_str()?.is_empty())
            {
                return None;
            }
            // Discard the entire replay if the provider adds a new detail
            // dialect. A stripped or partial signed object is not usable.
            for (name, value) in source.as_object()? {
                match name.as_str() {
                    "type" => {}
                    "id" | "signature" if value.is_null() => {}
                    "id" | "format" | "signature" => self.spend(value.as_str()?)?,
                    "index" if value.is_u64() => {}
                    "data" if field.is_none() => self.spend(value.as_str()?)?,
                    key if Some(key) == field => {
                        value.as_str()?;
                    }
                    _ => return None,
                }
            }
            let mut detail = source.clone();
            if let Some(field) = field {
                if let Some(text) = source.get(field).and_then(Value::as_str) {
                    rest = rest.strip_prefix(text)?;
                    let end = offset.checked_add(text.len())?;
                    detail[field] = json!([offset, end]);
                    offset = end;
                }
                if self
                    .details
                    .last_mut()
                    .is_some_and(|last| merge(last, &detail, field))
                {
                    continue;
                }
            }
            if self.details.len() >= MAX_PARTS {
                return None;
            }
            self.details.push(detail);
        }
        Some(())
    }

    fn spend(&mut self, value: &str) -> Option<()> {
        self.transcript.bytes = self.transcript.bytes.checked_sub(value.len())?;
        Some(())
    }

    pub(super) fn finish(self) -> Option<StreamChunk> {
        if self.visible_bytes == 0 && self.details.is_empty() {
            return None;
        }
        self.transcript.finish(PROVIDER, self.details)
    }
}

/// Text and summary deltas may receive their signature in a later frame.
/// Merge adjacent compatible ranges only. Encrypted entries are atomic.
fn merge(prior: &mut Value, next: &Value, field: &str) -> bool {
    const IDENTITY: [&str; 4] = ["index", "id", "format", "signature"];
    let present = |value: &Value| !value.is_null() && value != "";
    if prior["type"] != next["type"]
        || IDENTITY
            .iter()
            .any(|&key| present(&prior[key]) && present(&next[key]) && prior[key] != next[key])
    {
        return false;
    }
    if let Some(range) = next.get(field) {
        if prior.get(field).is_none() {
            prior[field] = range.clone();
        } else if prior[field][1] == range[0] {
            prior[field][1] = range[1].clone();
        } else {
            return false;
        }
    }
    for key in IDENTITY {
        if let Some(value) = next.get(key) {
            if prior.get(key).is_none() || (!present(&prior[key]) && present(value)) {
                prior[key] = value.clone();
            }
        }
    }
    true
}
