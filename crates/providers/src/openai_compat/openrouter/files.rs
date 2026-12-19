//! Reuse only complete direct Chat file annotations. A skipped or changed
//! document must never be recovered from private provider history.
//! <https://openrouter.ai/docs/guides/overview/multimodal/pdfs#skip-parsing-costs>

mod seal;
#[cfg(test)]
mod tests;

use opencode_core::{
    document::{
        sanitize_document_name, validate_document_payload, MAX_MESSAGE_ATTACHMENTS,
        MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES,
    },
    image::{decode_base64, image_mime_for_bytes},
    CompletionRequest, Message, MessagePart, Role,
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    io::{self, Write},
};
use uuid::Uuid;
use zeroize::Zeroizing;

/// A separate discriminator keeps older clients from treating ciphertext
/// as reasoning details. The runner drops this on an interrupted step.
pub(super) const PROVIDER: &str = "openrouter_pdf_chat";
const MAX_JSON: usize = 1024 * 1024;
const MAX_PARTS: usize = 1024;
const MAX_IMAGES: usize = 8;

struct Origin {
    context: blake3::Hash,
    filenames: Vec<String>,
    anonymous: bool,
}

pub(super) struct Scope {
    secret: Zeroizing<[u8; 32]>,
    model: String,
    origins: HashMap<Uuid, Origin>,
    previous: Option<Uuid>,
}

impl Scope {
    pub(super) fn for_model(model: &str, credential: &str) -> Option<Box<Self>> {
        let (owner, id) = model.split_once('/')?;
        if credential.trim().is_empty()
            || credential.trim().eq_ignore_ascii_case("public")
            || model.trim() != model
            || owner.is_empty()
            || id.is_empty()
            || id.contains('/')
        {
            return None;
        }
        Some(Box::new(Self {
            secret: Zeroizing::new(crate::replay_key(
                "TruongCode OpenRouter PDF credential v1",
                "openrouter",
                super::ENDPOINT,
                model,
                credential,
            )),
            model: model.to_owned(),
            origins: HashMap::new(),
            previous: None,
        }))
    }

    /// Bind the full input prefix, including tool results, to each user
    /// document. Later messages are allowed to append, never replace it.
    /// The dynamic output budget and cache breakpoints are not prompt data.
    pub(super) fn bind(&mut self, request: &CompletionRequest) -> Option<()> {
        if !request.messages.iter().any(|message| {
            message
                .parts
                .iter()
                .any(|part| matches!(part, MessagePart::Document { .. }))
        }) {
            return None;
        }
        let last = request.messages.last()?;
        if last.session_id.is_nil() {
            return None;
        }
        let mut context = blake3::Hasher::new_keyed(&self.secret);
        serde_json::to_writer(
            &mut context,
            &(
                &request.model_id,
                &request.system_prompt,
                &request.tools,
                request.reasoning_effort,
                request.temperature,
            ),
        )
        .ok()?;
        let mut ids = HashSet::new();
        let mut filenames = HashSet::new();
        let mut count = 0;
        for message in &request.messages {
            if message.session_id != last.session_id
                || message.id.is_nil()
                || !ids.insert(message.id)
            {
                return None;
            }
            serde_json::to_writer(&mut context, message).ok()?;
            let mut names = Vec::new();
            let mut size = 0usize;
            let mut unique = true;
            for part in &message.parts {
                let MessagePart::Document {
                    media_type,
                    data,
                    name,
                } = part
                else {
                    continue;
                };
                count += 1;
                if message.role != Role::User || count > MAX_MESSAGE_ATTACHMENTS {
                    return None;
                }
                size = size.checked_add(validate_document_payload(media_type, data).ok()?)?;
                if size > MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES {
                    return None;
                }
                let filename = sanitize_document_name(name.as_deref());
                unique &= filenames.insert(filename.clone());
                names.push(filename);
            }
            if !names.is_empty() && unique {
                self.origins.insert(
                    message.id,
                    Origin {
                        context: context.finalize(),
                        filenames: names,
                        anonymous: count == 1,
                    },
                );
            }
        }
        self.previous = Some(last.id);
        Some(())
    }

    pub(super) fn restore(
        &self,
        previous: &Message,
        message: &Message,
        record: &Value,
    ) -> Option<Vec<Value>> {
        if matches!(message.parts.last(), Some(MessagePart::StepMeta { model_id, .. }) if model_id != &self.model)
        {
            return None;
        }
        let origin = self.origins.get(&previous.id)?;
        if record.as_object()?.len() != 1 {
            return None;
        }
        let json = seal::decrypt(&self.secret, &origin.context, record["file_v1"].as_str()?)?;
        let files = serde_json::from_slice::<Vec<Value>>(&json).ok()?;
        if files.len() != origin.filenames.len() {
            return None;
        }
        let mut slots = HashSet::new();
        let mut hashes = HashSet::new();
        for file in &files {
            let (slot, hash) = origin.validate(file)?;
            if !slots.insert(slot) || !hashes.insert(hash) {
                return None;
            }
        }
        Some(files)
    }

    pub(super) fn capture(mut self) -> Option<Box<Capture>> {
        let origin = self.origins.remove(&self.previous?)?;
        // Leave room for the tag so neither plaintext nor its old allocation
        // is abandoned during buffer growth.
        let mut json = Zeroizing::new(Vec::with_capacity(MAX_JSON + 16));
        json.push(b'[');
        Some(Box::new(Capture {
            secret: self.secret,
            model: self.model,
            origin,
            seen: HashMap::new(),
            hashes: HashSet::new(),
            json,
            remaining: MAX_MESSAGE_ATTACHMENTS * 2,
        }))
    }
}

impl Origin {
    /// Only the documented file shape is safe to echo. Names never resolve to
    /// paths. A hash is an opaque upstream identifier, not a local checksum.
    fn validate<'a>(&self, entry: &'a Value) -> Option<(usize, &'a str)> {
        if entry["type"] != "file" || entry.as_object()?.len() != 2 {
            return None;
        }
        let file = entry["file"].as_object()?;
        let hash = file.get("hash")?.as_str()?;
        if hash.is_empty() || hash.len() > 256 || !hash.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        let slot = match file.get("name") {
            None if self.anonymous && file.len() == 2 => 0,
            Some(Value::String(name)) if file.len() == 3 => self
                .filenames
                .iter()
                .position(|expected| expected == name)?,
            _ => return None,
        };
        let parts = file.get("content")?.as_array()?;
        if parts.is_empty() || parts.len() > MAX_PARTS {
            return None;
        }
        let mut images = 0;
        let mut visible = false;
        for part in parts {
            if part.as_object()?.len() != 2 {
                return None;
            }
            match part["type"].as_str()? {
                "text" => visible |= !part["text"].as_str()?.trim().is_empty(),
                "image_url" => {
                    images += 1;
                    let image = part["image_url"].as_object()?;
                    if images > MAX_IMAGES || image.len() != 1 {
                        return None;
                    }
                    let (mime, data) = image
                        .get("url")?
                        .as_str()?
                        .strip_prefix("data:")?
                        .split_once(";base64,")?;
                    if data.len() > MAX_JSON {
                        return None;
                    }
                    let decoded = Zeroizing::new(decode_base64(data).ok()?);
                    if image_mime_for_bytes(&decoded) != Some(mime) {
                        return None;
                    }
                    visible = true;
                }
                _ => return None,
            }
        }
        visible.then_some((slot, hash))
    }
}

/// Never collect an unbounded parsed document, even when JSON escaping
/// expands a small number of characters.
struct Limited<'a>(&'a mut Vec<u8>);

impl Write for Limited<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() >= MAX_JSON.saturating_sub(self.0.len()) {
            return Err(io::Error::other("PDF annotation limit reached"));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) struct Capture {
    secret: Zeroizing<[u8; 32]>,
    model: String,
    origin: Origin,
    seen: HashMap<usize, blake3::Hash>,
    hashes: HashSet<String>,
    json: Zeroizing<Vec<u8>>,
    remaining: usize,
}

impl Capture {
    /// The SDK sends one or more complete annotations in a streaming delta.
    /// Ignore unrelated web citations. A conflicting file invalidates this batch.
    pub(super) fn observe(&mut self, frame: &Value, after_finish: bool) -> Option<()> {
        if !frame["model"].is_null() && frame["model"].as_str() != Some(self.model.as_str()) {
            return None;
        }
        let choice = &frame["choices"][0];
        if !choice["error"].is_null()
            || !choice["delta"]["error"].is_null()
            || (!choice["index"].is_null() && choice["index"] != 0)
            || frame["choices"].as_array().is_some_and(|all| all.len() > 1)
        {
            return None;
        }
        let entries = &choice["delta"]["annotations"];
        if entries.is_null() {
            return Some(());
        }
        let entries = entries.as_array()?;
        if after_finish || entries.len() > MAX_PARTS {
            return None;
        }
        for entry in entries {
            if entry["type"] != "file" {
                continue;
            }
            self.remaining = self.remaining.checked_sub(1)?;
            let (slot, hash) = self.origin.validate(entry)?;
            let offset = self.json.len();
            if offset > 1 {
                self.json.push(b',');
            }
            let start = self.json.len();
            serde_json::to_writer(Limited(&mut self.json), entry).ok()?;
            let digest = blake3::hash(&self.json[start..]);
            if let Some(earlier) = self.seen.get(&slot) {
                if *earlier != digest {
                    return None;
                }
                self.json.truncate(offset);
                continue;
            }
            if !self.hashes.insert(hash.to_owned()) {
                return None;
            }
            self.seen.insert(slot, digest);
        }
        Some(())
    }

    pub(super) fn finish(mut self) -> Option<String> {
        if self.seen.len() != self.origin.filenames.len() {
            return None;
        }
        self.json.push(b']');
        seal::encrypt(&self.secret, &self.origin.context, self.json)
    }
}
