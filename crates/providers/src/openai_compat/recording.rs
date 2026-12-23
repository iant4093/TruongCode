//! The model and serving protocol must both support the inline format.
//! No compatible relay, model alias, file upload or bearer URL fallback.
//! <https://developers.openai.com/api/docs/guides/audio-understanding>
//! <https://aistudio.google.com/docs/video-understanding#inline-video>
//! <https://aistudio.google.com/docs/audio>
use super::{CompletionRequest, MessagePart, OpenAiCompatProvider, ProviderError, Role};
use opencode_core::document::{MAX_MESSAGE_ATTACHMENTS, MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES};
use opencode_core::recording::{
    direct_recording_input, validate_recording_payload, MAX_MESSAGE_RECORDINGS,
};

pub(super) fn unsupported() -> ProviderError {
    ProviderError::Unsupported {
        message: "Audio or video is unavailable for this model, file format or endpoint. Select a compatible direct model or remove the attachment.".into(),
    }
}

pub(super) fn decoded_len(data: &str) -> usize {
    let padding = if data.ends_with("==") {
        2
    } else {
        usize::from(data.ends_with('='))
    };
    (data.len().div_ceil(4) * 3).saturating_sub(padding)
}

// The agent has already projected older recordings out of its outbound copy.
// Bound direct Provider callers too. The shared tool guard has already
// checked the tool-result pairing, format and lower per-turn limits.
pub(super) fn check(
    provider: &OpenAiCompatProvider,
    request: &CompletionRequest,
) -> Result<(), ProviderError> {
    if matches!(provider.config.api_key.trim(), "" | "public")
        || provider.model_aliases.contains_key(&request.model_id)
    {
        return Err(unsupported());
    }
    let input = direct_recording_input(
        &provider.provider_id,
        &provider.config.base_url,
        &request.model_id,
    )
    .ok_or_else(unsupported)?;
    let mut clips = 0;
    let mut encoded = 0_usize;
    for row in &request.messages {
        let mut total = 0_usize;
        let mut files = 0;
        let mut has_clip = false;
        for part in &row.parts {
            let bytes = match part {
                MessagePart::ToolResult { recordings, .. } => {
                    clips += recordings.len();
                    for clip in recordings {
                        encoded = encoded.saturating_add(clip.data.len());
                    }
                    if clips > MAX_MESSAGE_RECORDINGS || encoded > 60 * 1024 * 1024 {
                        return Err(unsupported());
                    }
                    continue;
                }
                MessagePart::Recording {
                    media_type, data, ..
                } => {
                    clips += 1;
                    has_clip = true;
                    encoded = encoded.saturating_add(data.len());
                    if row.role != Role::User
                        || !input.permits(media_type)
                        || clips > MAX_MESSAGE_RECORDINGS
                        || encoded > 60 * 1024 * 1024
                    {
                        return Err(unsupported());
                    }
                    validate_recording_payload(media_type, data).map_err(|error| {
                        ProviderError::Unsupported {
                            message: error.to_string(),
                        }
                    })?
                }
                MessagePart::Document { data, .. } | MessagePart::Image { data, .. } => {
                    decoded_len(data)
                }
                _ => continue,
            };
            total = total.saturating_add(bytes);
            files += 1;
        }
        if has_clip
            && (total > MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES || files > MAX_MESSAGE_ATTACHMENTS)
        {
            return Err(ProviderError::Unsupported {
                message:
                    "A message with recordings is limited to eight attachments totaling 20 MiB."
                        .into(),
            });
        }
    }
    Ok(())
}
