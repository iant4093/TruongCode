//! Retry a rejected request with historical binary content omitted from the
//! wire projection. All original parts stay in the store for replay/export.
use super::request::prompt_cache_breakpoints;
use crate::{CompletionRequest, Message, MessagePart, ModelSpec, ProviderError};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Default, Clone, Copy)]
pub(super) struct Kinds {
    images: bool,
    documents: bool,
}

impl Kinds {
    /// Authentication, invalid image data, network errors, generic 400s and
    /// context length errors have separate handling. A count rejection for
    /// one type should never silently remove other types.
    pub(super) fn retry(self, error: &ProviderError) -> Option<Self> {
        let ProviderError::Http {
            status, message, ..
        } = error
        else {
            return None;
        };
        let mut kinds = self;
        match status {
            413 => {}
            400 | 422 => {
                let normalized = message.to_ascii_lowercase().replace('_', " ");
                if ![
                    "too many ",
                    "maximum number of ",
                    "at most ",
                    "image count exceeds",
                    "document count exceeds",
                    "pdf count exceeds",
                    "image limit exceeded",
                    "pdf limit exceeded",
                    "maximum allowed number of ",
                ]
                .iter()
                .any(|phrase| normalized.contains(phrase))
                {
                    return None;
                }
                let mut words = normalized.split(|c: char| !c.is_ascii_alphanumeric());
                kinds.images &= words.clone().any(|word| matches!(word, "image" | "images"));
                kinds.documents &=
                    words.any(|word| matches!(word, "document" | "documents" | "pdf" | "pdfs"));
            }
            _ => return None,
        }
        (kinds.images || kinds.documents).then_some(kinds)
    }
}

pub(super) struct MediaWindow {
    previous: HashSet<Uuid>,
    reduced: Option<Kinds>,
}

impl MediaWindow {
    pub(super) fn new(history: &[Message]) -> Self {
        let previous = history
            .iter()
            .filter(|m| {
                m.parts.iter().any(|p| match p {
                    MessagePart::Image { .. } | MessagePart::Document { .. } => true,
                    MessagePart::ToolResult { images, .. } => !images.is_empty(),
                    _ => false,
                })
            })
            .map(|m| m.id)
            .collect();
        Self {
            previous,
            reduced: None,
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

    pub(super) fn prepare(&self, request: &mut CompletionRequest, model: &ModelSpec) -> Kinds {
        let mut visible = Kinds::default();
        if self.previous.is_empty() {
            return visible;
        }
        let remove = self.reduced.unwrap_or_default();
        for message in &mut request.messages {
            if !self.previous.contains(&message.id) {
                continue;
            }
            for part in &mut message.parts {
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
                    MessagePart::Image { .. } => visible.images = true,
                    MessagePart::Document { .. } => visible.documents = true,
                    MessagePart::ToolResult { images, .. } => visible.images |= !images.is_empty(),
                    _ => {}
                }
            }
        }
        if self.reduced.is_some() {
            request.prompt_cache_breakpoints =
                prompt_cache_breakpoints(model, request.tools.len(), &request.messages);
        }
        visible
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
        };
        let both = Kinds {
            images: true,
            documents: true,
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
