//! Redacted thinking is a whole, opaque content block. Only the originating
//! Messages route can return it, at its original position in an unchanged
//! assistant message. Nothing from the record can supply a tool call.

use super::{
    AnthropicConfig, CompletionRequest, Message, MessagePart, Role, StreamChunk, Uuid, Value,
};
use opencode_core::ProviderReplay;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, fmt};

#[cfg(test)]
mod tests;

const PROVIDER: &str = "anthropic_messages";
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_BLOCKS: usize = 128;
const MAX_PARTS: usize = 8192;

#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Opaque(String);

impl fmt::Debug for Opaque {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

// Unknown future block types may use an unrelated, non-string data field.
pub(super) fn decode_data<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<Opaque>, D::Error> {
    Ok(match Value::deserialize(input)? {
        Value::String(data) => Some(Opaque(data)),
        _ => None,
    })
}

/// A text block on either side of a hidden block can coalesce into one
/// canonical Text part. The byte offset lets us split that text on replay.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Block {
    pub(super) part: usize,
    pub(super) offset: usize,
    pub(super) data: Opaque,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    blocks: Vec<Block>,
    tag: String,
}

pub(super) struct Scope {
    session: Uuid,
    key: [u8; 32],
}

impl fmt::Debug for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scope").finish_non_exhaustive()
    }
}

impl Scope {
    pub(super) fn new(
        provider: Option<&str>,
        config: &AnthropicConfig,
        request: &CompletionRequest,
    ) -> Option<Self> {
        let session = request.messages.last()?.session_id;
        if provider != Some("anthropic")
            || config.base_url.trim_end_matches('/') != "https://api.anthropic.com"
            || !request.model_id.starts_with("claude-")
            || config.api_key.trim().is_empty()
            || session.is_nil()
            || request.messages.iter().any(|m| m.session_id != session)
        {
            return None;
        }
        let key = crate::replay_key(
            "TruongCode Anthropic redacted thinking key v1",
            provider?,
            "https://api.anthropic.com/v1/messages",
            &request.model_id,
            &config.api_key,
        );
        Some(Self { session, key })
    }

    fn anchor(&self, previous: &Message) -> Option<blake3::Hasher> {
        if previous.session_id != self.session {
            return None;
        }
        // The assistant UUID is allocated by the runner, outside the
        // provider contract. Its preceding message is already persisted.
        let mut mac = blake3::Hasher::new_keyed(&self.key);
        serde_json::to_writer(&mut mac, previous).ok()?;
        Some(mac)
    }

    pub(super) fn restore(&self, previous: &Message, message: &Message) -> Option<Vec<Block>> {
        if message.role != Role::Assistant || message.session_id != self.session {
            return None;
        }
        let parts = match message.parts.split_last()? {
            (MessagePart::StepMeta { .. }, parts) => parts,
            _ => &message.parts[..],
        };
        let (MessagePart::ProviderReplay(meta), visible) = parts.split_last()? else {
            return None;
        };
        if meta.provider != PROVIDER || visible.len() > MAX_PARTS {
            return None;
        }
        let blocks = meta.data["blocks"].as_array()?;
        if blocks.is_empty() || blocks.len() > MAX_BLOCKS {
            return None;
        }
        let mut budget = MAX_BYTES;
        for block in blocks {
            budget = budget.checked_sub(block["data"].as_str()?.len())?;
        }
        let record = Record::deserialize(&meta.data).ok()?;
        let expected = blake3::Hash::from_hex(record.tag).ok()?;
        if expected != tag(self.anchor(previous)?, &record.blocks, visible)? {
            return None;
        }
        Some(record.blocks)
    }
}

fn tag(mut mac: blake3::Hasher, blocks: &[Block], visible: &[MessagePart]) -> Option<blake3::Hash> {
    serde_json::to_writer(&mut mac, blocks).ok()?;
    for part in visible {
        match part {
            MessagePart::Text { .. } | MessagePart::Reasoning { .. } => {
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
            _ => return None,
        }
    }
    Some(mac.finalize())
}

/// Mirror the accumulator's visible parts under a hard memory budget.
/// The record is emitted only after a successful stop, never mid-stream.
pub(super) struct Capture {
    mac: blake3::Hasher,
    visible: Vec<MessagePart>,
    calls: HashMap<String, (usize, String)>,
    blocks: Vec<Block>,
    boundary: bool,
    remaining: usize,
}

impl Capture {
    pub(super) fn new(scope: &Scope, previous: &Message) -> Option<Self> {
        Some(Self {
            mac: scope.anchor(previous)?,
            visible: Vec::new(),
            calls: HashMap::new(),
            blocks: Vec::new(),
            boundary: false,
            remaining: MAX_BYTES,
        })
    }

    pub(super) fn block(&mut self, data: Opaque) -> Option<()> {
        if data.0.trim().is_empty() || self.blocks.len() >= MAX_BLOCKS {
            return None;
        }
        self.remaining = self.remaining.checked_sub(data.0.len())?;
        let (part, offset) = match self.visible.last() {
            Some(MessagePart::Text { text }) => (self.visible.len() - 1, text.len()),
            _ => (self.visible.len(), 0),
        };
        self.blocks.push(Block { part, offset, data });
        Some(())
    }

    pub(super) fn observe(&mut self, chunk: &StreamChunk) -> Option<()> {
        match chunk {
            StreamChunk::TextDelta(delta) => {
                self.remaining = self.remaining.checked_sub(delta.len())?;
                match self.visible.last_mut() {
                    Some(MessagePart::Text { text }) => text.push_str(delta),
                    _ => self.visible.push(MessagePart::text(delta)),
                }
            }
            StreamChunk::ReasoningBoundary => self.boundary = true,
            StreamChunk::ReasoningDelta(delta) | StreamChunk::ReasoningSignature(delta) => {
                self.remaining = self.remaining.checked_sub(delta.len())?;
                if std::mem::take(&mut self.boundary)
                    || !matches!(self.visible.last(), Some(MessagePart::Reasoning { .. }))
                {
                    self.visible.push(MessagePart::reasoning("", None));
                }
                let MessagePart::Reasoning { text, signature } = self.visible.last_mut()? else {
                    return None;
                };
                if matches!(chunk, StreamChunk::ReasoningDelta(_)) {
                    text.push_str(delta);
                } else {
                    signature.get_or_insert_with(String::new).push_str(delta);
                }
            }
            StreamChunk::ToolCallStart { call_id, name } => {
                self.remaining = self
                    .remaining
                    .checked_sub(call_id.len())?
                    .checked_sub(name.len())?;
                if self
                    .calls
                    .insert(call_id.clone(), (self.visible.len(), String::new()))
                    .is_some()
                {
                    return None;
                }
                self.visible
                    .push(MessagePart::tool_call(call_id, name, Value::Null));
            }
            // The provisional call contributed to visible positions and its
            // arguments may be incomplete. Never authenticate that replay.
            StreamChunk::ToolCallDiscarded { .. } => return None,
            StreamChunk::ToolCallArgsDelta { call_id, delta } => {
                self.remaining = self.remaining.checked_sub(delta.len())?;
                self.calls.get_mut(call_id)?.1.push_str(delta);
            }
            _ => {}
        }
        (self.visible.len() <= MAX_PARTS).then_some(())
    }

    pub(super) fn finish(mut self) -> Option<StreamChunk> {
        if self.blocks.is_empty() {
            return None;
        }
        for (position, raw) in self.calls.into_values() {
            let MessagePart::ToolCall { arguments, .. } = self.visible.get_mut(position)? else {
                return None;
            };
            if !raw.trim().is_empty() {
                *arguments = serde_json::from_str(&raw).ok()?;
                if !arguments.is_object() {
                    return None;
                }
            }
        }
        let tag = tag(self.mac, &self.blocks, &self.visible)?
            .to_hex()
            .to_string();
        let data = serde_json::to_value(Record {
            blocks: self.blocks,
            tag,
        })
        .ok()?;
        Some(StreamChunk::ProviderReplay(ProviderReplay {
            provider: PROVIDER.into(),
            data,
        }))
    }
}
