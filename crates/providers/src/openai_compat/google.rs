//! Gemini Chat attaches opaque thought signatures to individual function
//! calls. Only return an authenticated signature alongside its original
//! call. A replay record can never supply a tool name or arguments.

use super::{
    routes::Binding, CompletionRequest, Message, MessagePart, PendingToolCall, ReasoningEffort,
    StreamChunk,
};
use opencode_core::ProviderReplay;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) mod quota;

#[cfg(test)]
mod tests;

const PROVIDER: &str = "google_chat";
pub(super) const ENDPOINT: &str =
    "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions";
const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Replay {
    signatures: BTreeMap<String, String>,
    tag: String,
}

pub(super) struct Scope {
    binding: Binding,
    minimal: bool,
    xhigh: bool,
}

impl Scope {
    pub(super) fn new(
        provider: &str,
        endpoint: &str,
        model: &str,
        credential: &str,
    ) -> Option<Self> {
        if provider != "google" || endpoint != ENDPOINT || credential.trim().is_empty() {
            return None;
        }
        // https://aistudio.google.com/docs/openai#thinking and the individual
        // model limits at https://aistudio.google.com/docs/thinking
        let (minimal, xhigh) = match model {
            "gemini-4-neon" | "gemini-4-hydrogen" => (false, true),
            "gemini-4-carbon" | "gemini-4-argon" | "gemini-3.8-flash" => (false, false),
            "gemini-3.6-flash"
            | "gemini-3.5-flash"
            | "gemini-3.5-flash-lite"
            | "gemini-3.1-flash-lite" => (true, false),
            "gemini-helium" => (true, true),
            _ => return None,
        };
        Some(Self {
            binding: Binding::new(
                "TruongCode Google Chat replay key v2",
                provider,
                endpoint,
                model,
                credential,
            ),
            minimal,
            xhigh,
        })
    }

    pub(super) fn bind(&mut self, request: &CompletionRequest) {
        self.binding.bind(request);
    }

    pub(super) fn effort(&self, effort: ReasoningEffort) -> ReasoningEffort {
        use ReasoningEffort::*;
        match effort {
            Minimal if !self.minimal => Low,
            XHigh | Max if self.xhigh => XHigh,
            XHigh | Max => High,
            other => other,
        }
    }

    fn tag(
        anchor: [u8; 32],
        signatures: &BTreeMap<String, String>,
        parts: &[MessagePart],
    ) -> Option<blake3::Hash> {
        let mut mac = blake3::Hasher::new_keyed(&anchor);
        serde_json::to_writer(&mut mac, signatures).ok()?;
        for part in parts {
            match part {
                MessagePart::Text { .. }
                | MessagePart::Reasoning {
                    signature: None, ..
                } => {
                    serde_json::to_writer(&mut mac, part).ok()?;
                }
                MessagePart::ToolCall {
                    call_id,
                    name,
                    arguments,
                } => {
                    let mut args = arguments.clone();
                    args.sort_all_objects();
                    serde_json::to_writer(&mut mac, &(call_id, name, args)).ok()?;
                }
                MessagePart::StepMeta { .. } | MessagePart::ProviderReplay(_) => {}
                _ => return None,
            }
        }
        Some(mac.finalize())
    }

    pub(super) fn restore(
        &self,
        previous: Option<&Message>,
        message: &Message,
    ) -> Option<BTreeMap<String, String>> {
        let mut records = message.parts.iter().filter_map(|part| match part {
            MessagePart::ProviderReplay(record) => Some(record),
            _ => None,
        });
        let record = records.next()?;
        if record.provider != PROVIDER || records.next().is_some() {
            return None;
        }
        let anchor = self.binding.replay_anchor(previous?, message)?;
        let replay: Replay = serde_json::from_value(record.data.clone()).ok()?;
        let expected = blake3::Hash::from_hex(&replay.tag).ok()?;
        (expected == Self::tag(anchor, &replay.signatures, &message.parts)?)
            .then_some(replay.signatures)
    }
}

#[derive(Default)]
struct Call {
    signature: Option<String>,
    arguments: String,
    part_index: Option<usize>,
}

/// Retain only a bounded copy of what the accumulator will persist, with the
/// original tool positions even when arguments stream out of order. Failure
/// to capture metadata must not discard the ordinary completion.
pub(super) struct Capture {
    anchor: [u8; 32],
    parts: Vec<MessagePart>,
    calls: BTreeMap<u64, Call>,
    remaining: usize,
}

impl Capture {
    pub(super) fn new(scope: Scope) -> Option<Self> {
        Some(Self {
            anchor: scope.binding.request_anchor()?,
            parts: Vec::new(),
            calls: BTreeMap::new(),
            remaining: MAX_BYTES,
        })
    }

    pub(super) fn text(&mut self, value: &str, reasoning: bool) -> Option<()> {
        self.remaining = self.remaining.checked_sub(value.len())?;
        match (reasoning, self.parts.last_mut()) {
            (true, Some(MessagePart::Reasoning { text, .. }))
            | (false, Some(MessagePart::Text { text })) => text.push_str(value),
            (true, _) => self.parts.push(MessagePart::reasoning(value, None)),
            (false, _) => self.parts.push(MessagePart::text(value)),
        }
        Some(())
    }

    pub(super) fn tool(
        &mut self,
        index: u64,
        item: &Value,
        pending: &PendingToolCall,
    ) -> Option<()> {
        let call = self.calls.entry(index).or_default();
        if let Some(args) = item["function"]["arguments"].as_str() {
            self.remaining = self.remaining.checked_sub(args.len())?;
            call.arguments.push_str(args);
        }
        // An unsigned parallel call can carry an explicit null. It neither
        // replaces its own prior signature nor invalidates a signed sibling.
        if let Some(signature) = item
            .pointer("/extra_content/google/thought_signature")
            .filter(|value| !value.is_null())
        {
            let signature = signature.as_str().filter(|s| !s.trim().is_empty())?;
            match &call.signature {
                Some(previous) if previous != signature => return None,
                Some(_) => {}
                None => {
                    self.remaining = self.remaining.checked_sub(signature.len())?;
                    call.signature = Some(signature.to_owned());
                }
            }
        }
        if let (None, Some(id), Some(name)) =
            (call.part_index, &pending.started_call_id, &pending.name)
        {
            self.remaining = self
                .remaining
                .checked_sub(id.len())?
                .checked_sub(name.len())?;
            call.part_index = Some(self.parts.len());
            self.parts
                .push(MessagePart::tool_call(id, name, Value::Null));
        }
        Some(())
    }

    pub(super) fn finish(mut self) -> Option<StreamChunk> {
        let mut signatures = BTreeMap::new();
        for call in self.calls.into_values() {
            let MessagePart::ToolCall {
                call_id, arguments, ..
            } = self.parts.get_mut(call.part_index?)?
            else {
                return None;
            };
            // The core uses null for a call without argument deltas.
            if !call.arguments.trim().is_empty() {
                *arguments = serde_json::from_str(&call.arguments).ok()?;
                if !arguments.is_object() {
                    return None;
                }
            }
            if let Some(signature) = call.signature {
                if signatures.insert(call_id.clone(), signature).is_some() {
                    return None;
                }
            }
        }
        if signatures.is_empty() {
            return None;
        }
        let tag = Scope::tag(self.anchor, &signatures, &self.parts)?
            .to_hex()
            .to_string();
        Some(StreamChunk::ProviderReplay(ProviderReplay {
            provider: PROVIDER.to_owned(),
            data: serde_json::to_value(Replay { signatures, tag }).ok()?,
        }))
    }
}
