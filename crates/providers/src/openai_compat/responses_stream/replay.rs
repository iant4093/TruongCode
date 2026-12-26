//! Responses state belongs to the credential, route and request that issued it.
//! Keep only native metadata and offsets into the normal assistant message.
//! Never treat imported metadata as raw input or synthesize calls from it.

use std::ops::Range;

use opencode_core::{CompletionRequest, Message, MessagePart, ProviderReplay, Role, StreamChunk};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::super::{responses_patch, routes::Binding};
use super::{Decoder, Part};

const PROVIDER: &str = "openai_responses";
pub(super) const MAX_ENCRYPTED_BYTES: usize = 4 * 1024 * 1024;

// Older histories put calls after all text, and text and summary deltas may
// interleave. Record contiguous runs so we can restore the original items
// from the canonical messages, without storing a second copy of the text.
#[derive(Default)]
pub(super) struct Transcript {
    bytes: String,
    // Changes between summary and message are semantically meaningful,
    // while arbitrary SSE chunk boundaries are not.
    boundaries: Vec<(bool, usize)>,
}

impl Transcript {
    fn record(&mut self, delta: &str, summary: bool) {
        if self
            .boundaries
            .last()
            .is_none_or(|(prior, _)| *prior != summary)
        {
            self.boundaries.push((summary, self.bytes.len()));
        }
        self.bytes.push_str(delta);
    }

    pub(super) fn append(&mut self, part: &mut Part, delta: &str, summary: bool) {
        let start = self.bytes.len();
        self.record(delta, summary);
        match part.ranges.last_mut() {
            Some(previous) if previous.end == start => previous.end = self.bytes.len(),
            _ => part.ranges.push(start..self.bytes.len()),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Slot {
    Reasoning {
        encrypted: Option<String>,
        summary: Vec<Vec<Range<usize>>>,
    },
    Message {
        phase: Option<String>,
        content: Vec<Vec<Range<usize>>>,
    },
    FunctionCall,
    CustomPatch,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Replay {
    items: Vec<(String, Slot)>,
    tag: String,
}

type Call<'a> = (&'a str, &'a str, Value);

pub(in crate::openai_compat) struct Scope {
    checkpoint_key: [u8; 32],
    binding: Binding,
    pub(in crate::openai_compat) patch_session: Option<Uuid>,
}

impl Scope {
    pub(in crate::openai_compat) fn new(
        provider: &str,
        endpoint: &str,
        model: &str,
        credential: &str,
    ) -> Self {
        Self {
            checkpoint_key: crate::openai_compat::replay_key(
                "TruongCode Responses replay key v1",
                provider,
                endpoint,
                model,
                credential,
            ),
            binding: Binding::new(
                "TruongCode Responses assistant replay key v2",
                provider,
                endpoint,
                model,
                // The public OpenCode route supplies a process-local value.
                // A literal shared token cannot authenticate stored history.
                if credential.trim() == "public" {
                    ""
                } else {
                    credential
                },
            ),
            patch_session: None,
        }
    }

    pub(in crate::openai_compat) fn bind(&mut self, request: &CompletionRequest) {
        self.binding.bind(request);
    }

    /// The replacement window and its canonical history are authenticated
    /// separately so encoding a foreground step need not carry the old chat.
    pub(in crate::openai_compat) fn checkpoint_tag(
        &self,
        value: &impl Serialize,
    ) -> Option<blake3::Hash> {
        let mut hasher = blake3::Hasher::new_keyed(&self.checkpoint_key);
        hasher.update(b"TruongCode Responses compacted window v1");
        serde_json::to_writer(&mut hasher, value).ok()?;
        Some(hasher.finalize())
    }

    // Bind each payload to the assistant content and calls. Edits and
    // partially saved turns then fall back to ordinary history without
    // stale items. No stable credential fingerprint is stored.
    fn tag(
        &self,
        anchor: [u8; 32],
        items: &[(String, Slot)],
        visible: &Transcript,
        calls: &mut [Call<'_>],
    ) -> Option<blake3::Hash> {
        for (_, _, args) in &mut *calls {
            args.sort_all_objects();
        }
        let mut hasher = blake3::Hasher::new_keyed(&anchor);
        // A patch also requires the live tool projection for this session.
        if items
            .iter()
            .any(|(_, slot)| matches!(slot, Slot::CustomPatch))
        {
            hasher.update(b"TruongCode Responses custom patch v1");
            hasher.update(self.patch_session?.as_bytes());
        }
        hasher.update(blake3::hash(visible.bytes.as_bytes()).as_bytes());
        serde_json::to_writer(&mut hasher, &(items, &visible.boundaries, calls)).ok()?;
        Some(hasher.finalize())
    }

    pub(super) fn save(&self, decoder: &Decoder, transcript: &Transcript) -> Option<StreamChunk> {
        let anchor = self.binding.request_anchor()?;
        if !decoder.items.values().any(|i| {
            matches!(i.kind.as_str(), "reasoning" | "custom_tool_call") || i.phase.is_some()
        }) || decoder.items.last_key_value()?.1.kind == "reasoning"
        {
            return None;
        }
        let mut items = Vec::new();
        let mut calls = Vec::new();
        let mut remaining = MAX_ENCRYPTED_BYTES;
        for item in decoder.items.values() {
            if !item.finalized || item.id.len() > 512 || item.invalid_metadata {
                return None;
            }
            let ranges = || item.parts.values().map(|p| p.ranges.clone()).collect();
            let slot = match item.kind.as_str() {
                "reasoning" => {
                    if let Some(data) = &item.encrypted {
                        remaining = remaining.checked_sub(data.len())?;
                    }
                    Slot::Reasoning {
                        encrypted: item.encrypted.clone(),
                        summary: ranges(),
                    }
                }
                "message" => Slot::Message {
                    phase: item.phase.clone(),
                    content: ranges(),
                },
                "function_call" => {
                    calls.push((
                        item.call_id.as_str(),
                        item.name.as_str(),
                        serde_json::from_str(&item.args.value).ok()?,
                    ));
                    Slot::FunctionCall
                }
                "custom_tool_call" => {
                    calls.push((
                        item.call_id.as_str(),
                        item.name.as_str(),
                        json!({"patch": item.args.value}),
                    ));
                    Slot::CustomPatch
                }
                _ => return None,
            };
            items.push((item.id.clone(), slot));
        }
        let tag = self.tag(anchor, &items, transcript, &mut calls)?;
        let replay = Replay {
            items,
            tag: tag.to_hex().to_string(),
        };
        Some(StreamChunk::ProviderReplay(ProviderReplay {
            provider: PROVIDER.to_owned(),
            data: serde_json::to_value(replay).ok()?,
        }))
    }

    pub(in crate::openai_compat) fn restore(
        &self,
        previous: Option<&Message>,
        message: &Message,
    ) -> Option<Vec<Value>> {
        if message.role != Role::Assistant {
            return None;
        }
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
        let mut visible = Transcript::default();
        let mut calls = Vec::new();
        for part in &message.parts {
            match part {
                MessagePart::Reasoning {
                    text,
                    signature: None,
                } => visible.record(text, true),
                MessagePart::Text { text } => visible.record(text, false),
                MessagePart::ToolCall {
                    call_id,
                    name,
                    arguments,
                } => calls.push((call_id.as_str(), name.as_str(), arguments.clone())),
                MessagePart::StepMeta { .. } | MessagePart::ProviderReplay(_) => {}
                _ => return None,
            }
        }
        let actual = self.tag(anchor, &replay.items, &visible, &mut calls)?;
        if blake3::Hash::from_hex(&replay.tag).ok()? != actual {
            return None;
        }
        let mut calls = calls.into_iter();
        let mut result = Vec::new();
        for (id, slot) in replay.items {
            let mut item = match slot {
                Slot::Reasoning {
                    encrypted: Some(encrypted),
                    summary,
                } => json!({
                    "type":"reasoning", "encrypted_content":encrypted,
                    "summary":parts(&visible.bytes, summary, "summary_text")?,
                }),
                // A summary alone isn't a valid stateless reasoning item.
                Slot::Reasoning {
                    encrypted: None, ..
                } => continue,
                Slot::Message { phase, content } => {
                    if content.is_empty() {
                        continue;
                    }
                    let mut item = json!({
                        "type":"message", "role":"assistant", "status":"completed",
                        "content":parts(&visible.bytes, content, "output_text")?,
                    });
                    if let Some(phase) = phase {
                        item["phase"] = phase.into();
                    }
                    item
                }
                Slot::FunctionCall => {
                    let (call_id, name, args) = calls.next()?;
                    json!({
                        "type":"function_call", "name":name, "call_id":call_id,
                        "arguments":args.to_string(), "status":"completed",
                    })
                }
                Slot::CustomPatch => {
                    let (call_id, name, args) = calls.next()?;
                    let input = args["patch"].as_str()?;
                    if self.patch_session != Some(message.session_id)
                        || name != responses_patch::NAME
                        || !responses_patch::valid_input(input)
                    {
                        return None;
                    }
                    json!({
                        "type":"custom_tool_call", "name":name, "call_id":call_id,
                        "input":input,
                    })
                }
            };
            if !id.is_empty() {
                item["id"] = id.into();
            }
            result.push(item);
        }
        calls.next().is_none().then_some(result)
    }
}

fn parts(text: &str, spans: Vec<Vec<Range<usize>>>, kind: &str) -> Option<Vec<Value>> {
    spans
        .into_iter()
        .map(|runs| {
            let mut part = String::new();
            for range in runs {
                part.push_str(text.get(range)?);
            }
            Some(json!({"type":kind, "text":part}))
        })
        .collect()
}
