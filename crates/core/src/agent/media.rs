//! Retry a rejected request with historical binary content omitted from the
//! wire projection. All original parts stay in the store for replay/export.
use super::request::prompt_cache_breakpoints;
use super::UserAttachment;
use crate::document::{MAX_MESSAGE_ATTACHMENTS, MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES};
use crate::recording::{validate_recording_payload, MAX_MESSAGE_RECORDINGS};
use crate::{
    CompletionRequest, InputMedia, Message, MessagePart, ModelSpec, PdfInput, ProviderError,
};
use std::collections::HashSet;
use uuid::Uuid;

/// Check the route before submitting a draft. Callers have already checked
/// file signatures, decoded lengths and the global attachment limits.
pub fn validate_model_attachments<'a>(
    model: &ModelSpec,
    files: impl IntoIterator<Item = &'a UserAttachment>,
) -> Result<(), ProviderError> {
    let defaults = InputMedia::default();
    let rules = model.input_media.as_ref().unwrap_or(&defaults);
    let mut budget = ImageBudget::new(rules);
    let mut recordings = 0;
    let mut total = 0_usize;
    let mut count = 0;
    for file in files {
        count += 1;
        let data = match file {
            UserAttachment::Image(file) => &file.data,
            UserAttachment::Document(file) => &file.data,
            UserAttachment::Recording(file) => &file.data,
        };
        // Count decoded lengths without allocating another copy of each
        // image or document. Hosts have checked canonical base64 already.
        let padding = if data.ends_with("==") {
            2
        } else {
            usize::from(data.ends_with('='))
        };
        total = total.saturating_add((data.len().div_ceil(4) * 3).saturating_sub(padding));
        let problem = match file {
            UserAttachment::Image(image) => {
                budget.accept(&image.media_type, image.data.len()).err()
            }
            UserAttachment::Document(_) if rules.pdf == Some(PdfInput::Unsupported) => Some(
                "This model cannot accept inline PDF documents. Remove the PDF or switch models.",
            ),
            UserAttachment::Document(_) => None,
            UserAttachment::Recording(file) => {
                recordings += 1;
                if recordings > MAX_MESSAGE_RECORDINGS {
                    Some("Attach up to four audio or video files at a time.")
                } else if !rules.permits_recording(&file.media_type) {
                    Some(if file.media_type.starts_with("video/") {
                        "This model and endpoint cannot accept that video. Remove it or switch to a supported direct Gemini model."
                    } else {
                        "This model and endpoint cannot accept that audio format. Remove it or switch to a supported direct audio model."
                    })
                } else {
                    validate_recording_payload(&file.media_type, &file.data).map_err(|error| {
                        ProviderError::Unsupported {
                            message: error.to_string(),
                        }
                    })?;
                    None
                }
            }
        };
        if let Some(message) = problem {
            return Err(ProviderError::Unsupported {
                message: message.into(),
            });
        }
    }
    if recordings != 0
        && (count > MAX_MESSAGE_ATTACHMENTS || total > MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES)
    {
        return Err(ProviderError::Unsupported {
            message: "Attach up to eight files totaling at most 20 MiB.".to_owned(),
        });
    }
    Ok(())
}

struct ImageBudget<'a> {
    rules: &'a InputMedia,
    slots: usize,
    bytes: usize,
}

impl<'a> ImageBudget<'a> {
    fn new(rules: &'a InputMedia) -> Self {
        Self {
            rules,
            slots: rules.max_images.map_or(usize::MAX, |v| v.get()),
            bytes: rules
                .max_encoded_image_bytes
                .map_or(usize::MAX, |v| v.get()),
        }
    }

    fn accept(&mut self, mime: &str, bytes: usize) -> Result<(), &'static str> {
        if !self.rules.permits_image(mime) {
            return Err(
                if self
                    .rules
                    .images
                    .as_ref()
                    .is_some_and(|allowed| allowed.is_empty())
                {
                    "This model cannot accept images. Remove the images or switch models."
                } else {
                    "This model cannot accept that image format. Convert the image or switch models."
                },
            );
        }
        if self.slots == 0 {
            return Err("Too many images for this model. Remove an image or switch models.");
        }
        if bytes > self.bytes {
            return Err("Encoded images exceed this model’s size limit. Use smaller images or switch models.");
        }
        self.slots -= 1;
        self.bytes -= bytes;
        Ok(())
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct Kinds {
    images: bool,
    documents: bool,
    audio: bool,
    video: bool,
}

impl Kinds {
    /// Authentication, invalid image data, network errors, generic 400s and
    /// context length errors have separate handling. A count rejection for
    /// one type should never silently remove other types.
    pub(super) fn retry(self, error: &ProviderError) -> Option<Self> {
        use super::InputLimit;
        let kinds = match InputLimit::from_error(error)? {
            InputLimit::Context => return None,
            InputLimit::Payload => self,
            InputLimit::Media => Self {
                images: self.images,
                documents: self.documents,
                ..Self::default()
            },
            InputLimit::Images => Self {
                images: self.images,
                ..Self::default()
            },
            InputLimit::Documents => Self {
                documents: self.documents,
                ..Self::default()
            },
            InputLimit::Audio => Self {
                audio: self.audio,
                ..Self::default()
            },
            InputLimit::Video => Self {
                video: self.video,
                ..Self::default()
            },
        };
        (kinds.images || kinds.documents || kinds.audio || kinds.video).then_some(kinds)
    }
}

pub(super) struct MediaWindow {
    previous: HashSet<Uuid>,
    reduced: Option<Kinds>,
    notified: bool,
}

impl MediaWindow {
    pub(super) fn new(history: &[Message]) -> Self {
        let previous = history
            .iter()
            .filter(|m| {
                m.parts.iter().any(|p| match p {
                    MessagePart::Image { .. }
                    | MessagePart::Document { .. }
                    | MessagePart::Recording { .. } => true,
                    MessagePart::ToolResult { images, .. } => !images.is_empty(),
                    _ => false,
                })
            })
            .map(|m| m.id)
            .collect();
        Self {
            previous,
            reduced: None,
            notified: false,
        }
    }

    /// Trigger at most once per turn and only when visible data changes.
    pub(super) fn recover(&mut self, visible: Kinds, error: &ProviderError) -> bool {
        if self.reduced.is_some() {
            return false;
        }
        self.reduced = visible.retry(error);
        self.reduced.is_some()
    }

    // Keep small histories intact. When more than four clips or 60 MiB of
    // encoded recordings are visible, retain the newest two within 30 MiB.
    // Never sacrifice an explicit current-turn file to fit older ones.
    fn project_recordings(&self, messages: &mut [Message], rules: &InputMedia) -> bool {
        let mut count = 0_usize;
        let mut bytes = 0_usize;
        let mut reserved = 0_usize;
        let mut reserved_bytes = 0_usize;
        let mut tool_count = 0_usize;
        let mut tool_bytes = 0_usize;
        for row in messages.iter() {
            for part in &row.parts {
                if let MessagePart::ToolResult { recordings, .. } = part {
                    tool_count += recordings.len();
                    for clip in recordings {
                        tool_bytes = tool_bytes.saturating_add(clip.data.len());
                    }
                }
                if let MessagePart::Recording {
                    media_type, data, ..
                } = part
                {
                    let current = !self.previous.contains(&row.id);
                    if current || rules.permits_recording(media_type) {
                        count += 1;
                        bytes = bytes.saturating_add(data.len());
                    }
                    if current {
                        reserved += 1;
                        reserved_bytes = reserved_bytes.saturating_add(data.len());
                    }
                }
            }
        }
        // After explicit current files, favor reviewed tool recordings
        // over older history. Retain the existing small-history policy.
        let encoded_limit = 60_usize * 1024 * 1024;
        let reduce = count.saturating_add(tool_count) > MAX_MESSAGE_RECORDINGS
            || bytes.saturating_add(tool_bytes) > encoded_limit;
        let mut slots = 2_usize.saturating_sub(reserved).saturating_sub(tool_count);
        let mut remaining = (30_usize * 1024 * 1024)
            .saturating_sub(reserved_bytes)
            .saturating_sub(tool_bytes);
        let mut changed = false;
        for row in messages
            .iter_mut()
            .rev()
            .filter(|row| self.previous.contains(&row.id))
        {
            for part in row.parts.iter_mut().rev() {
                let MessagePart::Recording {
                    media_type, data, ..
                } = part
                else {
                    continue;
                };
                let reason = if !rules.permits_recording(media_type) {
                    "the selected model or endpoint cannot accept this format"
                } else if reduce && (slots == 0 || data.len() > remaining) {
                    "the recording history exceeds the request limit"
                } else {
                    slots = slots.saturating_sub(1);
                    remaining = remaining.saturating_sub(data.len());
                    continue;
                };
                let kind = if media_type.starts_with("video/") {
                    "video"
                } else {
                    "audio"
                };
                *part = MessagePart::text(format!("[Earlier {kind} omitted because {reason}. Ask the user to attach it again if needed.]"));
                changed = true;
            }
        }
        if reduce && tool_count > 0 {
            let mut room = MAX_MESSAGE_RECORDINGS.saturating_sub(reserved);
            let mut room_bytes = encoded_limit.saturating_sub(reserved_bytes);
            // History kept above can consume at most the smaller rolling
            // allowance. It is empty whenever the current files fill it.
            for row in messages.iter_mut().rev() {
                for part in row.parts.iter_mut().rev() {
                    if let MessagePart::ToolResult {
                        recordings, output, ..
                    } = part
                    {
                        let before = recordings.len();
                        recordings.retain(|clip| {
                            if room == 0 || clip.data.len() > room_bytes {
                                return false;
                            }
                            room -= 1;
                            room_bytes -= clip.data.len();
                            true
                        });
                        if recordings.len() < before {
                            changed = true;
                            output
                                .push_str("\n[Tool recording omitted to fit the current prompt.]");
                        }
                    }
                }
            }
        }
        changed
    }

    /// Reserve space for the explicit current prompt before considering
    /// newer tool results and history. The original transcript is untouched.
    fn project(&self, messages: &mut [Message], rules: &InputMedia) -> bool {
        let mut budget = ImageBudget::new(rules);
        for message in messages
            .iter()
            .filter(|message| !self.previous.contains(&message.id))
        {
            for part in &message.parts {
                if let MessagePart::Image {
                    media_type, data, ..
                } = part
                {
                    // New user images passed preflight together. A current
                    // attachment is never silently removed for an older one.
                    let _ = budget.accept(media_type, data.len());
                }
            }
        }
        let mut changed = false;
        for message in messages.iter_mut().rev() {
            let earlier = self.previous.contains(&message.id);
            for part in &mut message.parts {
                match part {
                    MessagePart::Image {
                        media_type, data, ..
                    } if earlier && budget.accept(media_type, data.len()).is_err() => {
                        *part = MessagePart::text(
                            "[Earlier image omitted for this model’s input limits]",
                        );
                        changed = true;
                    }
                    MessagePart::Document { .. }
                        if earlier && rules.pdf == Some(PdfInput::Unsupported) =>
                    {
                        *part = MessagePart::text(
                            "[Earlier PDF omitted because this model cannot accept inline PDFs]",
                        );
                        changed = true;
                    }
                    MessagePart::ToolResult { images, output, .. } if !images.is_empty() => {
                        let before = images.len();
                        images.retain(|image| {
                            budget.accept(&image.media_type, image.data.len()).is_ok()
                        });
                        if before != images.len() {
                            output
                                .push_str("\n[Tool images omitted for this model’s input limits]");
                            changed = true;
                        }
                    }
                    _ => {}
                }
            }
        }
        changed
    }

    pub(super) fn prepare(
        &mut self,
        request: &mut CompletionRequest,
        model: &ModelSpec,
    ) -> (Kinds, bool) {
        let defaults = InputMedia::default();
        let rules = model.input_media.as_ref().unwrap_or(&defaults);
        let mut changed = self.project_recordings(&mut request.messages, rules);
        if model.input_media.is_some() {
            changed |= self.project(&mut request.messages, rules);
        }
        let notify = changed && !self.notified;
        self.notified |= changed;
        let mut visible = Kinds::default();
        let remove = self.reduced.unwrap_or_default();
        for message in &mut request.messages {
            let earlier = self.previous.contains(&message.id);
            for part in &mut message.parts {
                // A live resource can be dropped independently from an explicit
                // file in the current user prompt. Keep its paired tool text.
                if let MessagePart::ToolResult {
                    documents,
                    recordings,
                    output,
                    ..
                } = part
                {
                    let before = recordings.len();
                    recordings.retain(|clip| {
                        let video = clip.media_type.starts_with("video/");
                        if video {
                            visible.video |= !remove.video;
                            !remove.video
                        } else {
                            visible.audio |= !remove.audio;
                            !remove.audio
                        }
                    });
                    if recordings.len() < before {
                        output.push_str("\n[Tool recording omitted after provider media limit]");
                    }
                    if remove.documents && !documents.is_empty() {
                        documents.clear();
                        output.push_str("\n[Tool PDF omitted after provider media limit]");
                    }
                    visible.documents |= !documents.is_empty();
                }
                if !earlier {
                    continue;
                }
                match part {
                    MessagePart::Image { .. } if remove.images => {
                        *part =
                            MessagePart::text("[Earlier image omitted after provider media limit]");
                    }
                    MessagePart::Document { .. } if remove.documents => {
                        *part =
                            MessagePart::text("[Earlier PDF omitted after provider media limit]");
                    }
                    MessagePart::ToolResult { images, output, .. }
                        if remove.images && !images.is_empty() =>
                    {
                        images.clear();
                        output
                            .push_str("\n[Earlier tool images omitted after provider media limit]");
                    }
                    MessagePart::Recording { media_type, .. } => {
                        let video = media_type.starts_with("video/");
                        if (video && remove.video) || (!video && remove.audio) {
                            *part = MessagePart::text(if video {
                                "[Earlier video omitted after provider media limit]"
                            } else {
                                "[Earlier audio omitted after provider media limit]"
                            });
                        } else if video {
                            visible.video = true;
                        } else {
                            visible.audio = true;
                        }
                    }
                    MessagePart::Image { .. } => visible.images = true,
                    MessagePart::Document { .. } => visible.documents = true,
                    MessagePart::ToolResult { images, .. } => visible.images |= !images.is_empty(),
                    _ => {}
                }
            }
        }
        if changed || self.reduced.is_some() {
            request.prompt_cache_breakpoints =
                prompt_cache_breakpoints(model, request.tools.len(), &request.messages);
        }
        (visible, notify)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_retry_is_scoped_to_the_rejected_kind_and_visible_content() {
        let images = Kinds {
            images: true,
            documents: false,
            ..Kinds::default()
        };
        let both = Kinds {
            images: true,
            documents: true,
            ..Kinds::default()
        };
        let error = |status, message: &str| ProviderError::Http {
            status,
            message: message.to_owned(),
            retry_after: None,
        };
        for rejected in [
            error(400, "invalid image data"),
            error(403, "too many images"),
            error(422, "at most 2 documents"),
            error(429, "too many requests"),
        ] {
            assert!(images.retry(&rejected).is_none());
        }
        let limited = both.retry(&error(400, "too_many_pdfs")).unwrap();
        assert!(limited.documents && !limited.images);
        assert!(Kinds::default().retry(&error(413, "too large")).is_none());
        assert!(images
            .retry(&ProviderError::Transport {
                message: "too many images".into()
            })
            .is_none());
    }
}
