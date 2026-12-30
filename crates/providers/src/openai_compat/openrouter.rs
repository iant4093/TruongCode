//! OpenRouter Chat uses a nested reasoning object and assistant
//! `reasoning_details` for encrypted and signed tool continuations.
//! <https://openrouter.ai/docs/guides/best-practices/reasoning-tokens>

mod files;

use super::{
    routes::{Binding, Transcript, MAX_PARTS},
    CompletionRequest, Message, MessagePart, StreamChunk,
};
use serde::Serialize;
use serde_json::{json, Value};

const ENDPOINT: &str = "https://openrouter.ai/api/v1/chat/completions";
const PROVIDER: &str = "openrouter_chat";

pub(super) fn cache_workspace(base: &str, root: &std::path::Path) -> Option<blake3::Hash> {
    let base = base.strip_suffix('/').unwrap_or(base);
    if !matches!(base, "https://openrouter.ai/api/v1" | ENDPOINT)
        || !root.is_absolute()
        || root
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return None;
    }
    // Preserve distinct native paths, including non-UTF-8 workspace names.
    Some(blake3::hash(root.as_os_str().as_encoded_bytes()))
}

fn fixed_slug(value: &str) -> bool {
    value.starts_with(|c: char| c.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b))
}

pub(super) struct Scope {
    binding: Option<Binding>,
    files: Option<Box<files::Scope>>,
}

impl Scope {
    pub(super) fn new(provider: &str, endpoint: &str, model: &str, key: &str) -> Option<Self> {
        if provider != "openrouter" || endpoint != ENDPOINT || model.trim().is_empty() {
            return None;
        }
        // A router or moving alias can choose a different upstream model on
        // each turn. Keep the normal request controls, with no private replay.
        let fixed = !model.starts_with("openrouter/") && !model.starts_with('~');
        Some(Self {
            binding: fixed.then(|| {
                Binding::new(
                    "TruongCode OpenRouter reasoning details key v1",
                    provider,
                    endpoint,
                    model,
                    key,
                )
            }),
            files: if fixed {
                files::Scope::for_model(model, key)
            } else {
                None
            },
        })
    }

    pub(super) fn bind(&mut self, request: &CompletionRequest) {
        if let Some(binding) = &mut self.binding {
            binding.bind(request);
        }
        if self
            .files
            .as_mut()
            .is_some_and(|files| files.bind(request).is_none())
        {
            self.files = None;
        }
    }

    /// OpenRouter uses prompt_cache_key for sticky routing when neither a
    /// session field nor a session header is supplied. This is independent
    /// of explicit cache markers and does not request a paid TTL.
    /// <https://openrouter.ai/docs/guides/best-practices/prompt-caching>
    pub(super) fn cache_key(
        &self,
        workspace: Option<&blake3::Hash>,
        model: &str,
        credential: &str,
    ) -> Option<String> {
        let workspace = workspace?;
        let session = self.binding.as_ref()?.session()?;
        let (owner, slug) = model.split_once('/')?;
        let slug = slug.strip_suffix(":free").unwrap_or(slug);
        if credential.trim().is_empty()
            || credential.trim().eq_ignore_ascii_case("public")
            || !fixed_slug(owner)
            || !fixed_slug(slug)
            || matches!(slug, "latest" | "auto" | "free")
            || slug.ends_with("-latest")
        {
            return None;
        }

        // Use a separate domain from saved reasoning and PDF annotations.
        // The model includes its variant. Both remaining inputs have fixed
        // lengths, and neither the local ID nor the root goes on the wire.
        let key = zeroize::Zeroizing::new(crate::replay_key(
            "TruongCode OpenRouter prompt affinity v1",
            "openrouter",
            ENDPOINT,
            model,
            credential,
        ));
        let mut hash = blake3::Hasher::new_keyed(&key);
        hash.update(workspace.as_bytes());
        hash.update(session.as_bytes());
        Some(hash.finalize().to_hex().to_string())
    }

    pub(super) fn restore(&self, previous: &Message, message: &Message) -> Option<History> {
        let binding = self.binding.as_ref()?;
        let (parts, records, annotations) =
            if let Some((parts, records)) = binding.restore(files::PROVIDER, previous, message) {
                let (sealed, details) = records.split_last()?;
                let annotations = self.files.as_ref()?.restore(previous, message, sealed)?;
                (parts, details, annotations)
            } else {
                let (parts, records) = binding.restore(PROVIDER, previous, message)?;
                (parts, records, Vec::new())
            };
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
            // The record discriminator may have been edited independently.
            // Never serialize a sealed PDF record as a reasoning detail.
            if text_field(record).is_none() && record["type"] != "reasoning.encrypted" {
                return None;
            }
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
            annotations,
        })
    }
}

#[derive(Serialize)]
pub(super) struct History {
    #[serde(skip_serializing_if = "String::is_empty")]
    reasoning: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reasoning_details: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    annotations: Vec<Value>,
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
    detail_bytes: usize,
    files: Option<Box<files::Capture>>,
    has_answer: bool,
}

impl Capture {
    pub(super) fn new(scope: Scope) -> Option<Self> {
        Some(Self {
            transcript: Transcript::new(scope.binding?)?,
            details: Vec::new(),
            visible_bytes: 0,
            detail_bytes: 0,
            files: scope.files.and_then(|files| files.capture()),
            has_answer: false,
        })
    }

    pub(super) fn observe(&mut self, chunk: &StreamChunk) -> Option<()> {
        self.transcript.observe(chunk)?;
        self.has_answer |= matches!(chunk, StreamChunk::ToolCallStart { .. })
            || matches!(chunk, StreamChunk::TextDelta(text) if !text.trim().is_empty());
        if let StreamChunk::ReasoningDelta(delta) = chunk {
            self.visible_bytes = self.visible_bytes.checked_add(delta.len())?;
        }
        Some(())
    }

    pub(super) fn annotations(&mut self, frame: &Value, after_finish: bool) {
        if self
            .files
            .as_mut()
            .is_some_and(|files| files.observe(frame, after_finish).is_none())
        {
            // Annotation failures do not corrupt independent signed reasoning.
            self.files = None;
        }
    }

    /// Store only byte ranges into displayed reasoning, and never expose
    /// opaque data, signatures, IDs or the native descriptors as deltas.
    pub(super) fn details(&mut self, details: &Value, visible: &str) -> Option<()> {
        // If the UI already received this block as scalar deltas, attach
        // the later descriptor to exactly those bytes. A mismatch disables
        // replay as usual. No text or signature is re-emitted to the user.
        let late = visible.is_empty();
        let mut offset = if late {
            self.detail_bytes
        } else {
            self.visible_bytes
        };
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
                    if late && !text.is_empty() {
                        self.transcript.reasoning_at(offset)?.strip_prefix(text)?;
                    } else {
                        rest = rest.strip_prefix(text)?;
                    }
                    let end = offset.checked_add(text.len())?;
                    self.detail_bytes = end;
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

    pub(super) fn finish(mut self) -> Option<StreamChunk> {
        if self.has_answer && self.details.len() < MAX_PARTS {
            if let Some(sealed) = self.files.and_then(|files| files.finish()) {
                if sealed.len() <= self.transcript.bytes {
                    self.details.push(json!({"file_v1":sealed}));
                    return self.transcript.finish(files::PROVIDER, self.details);
                }
            }
        }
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
