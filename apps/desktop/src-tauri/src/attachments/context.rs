//! Only a new, explicit user send may turn reviewed UTF-8 into prompt data.
//! Persisted media validation and automatic resumes keep their old contract.
use super::{
    validate_media, AttachmentInput, UserAttachment, ERR_TOO_MANY_ATTACHMENTS, MAX_ATTACHMENTS,
};
use opencode_tui::local_context::{LocalContext, DIRECTORY_TYPE, FILE_TYPE, MAX_CONTEXT_BYTES};

pub(crate) const TOO_LARGE: &str = "Text attachments can total at most 1 MiB.";

pub(crate) fn unsupported(directory: bool) -> &'static str {
    if directory {
        "Could not read this folder listing."
    } else {
        "That file is not supported as text context."
    }
}

/// The first result is populated only when a context item extends the prompt.
/// Media stays in user-selected order, after a single text part.
pub(crate) fn validate_prompt(
    prompt: Option<&str>,
    inputs: Vec<AttachmentInput>,
) -> Result<(Option<String>, Vec<UserAttachment>), String> {
    if inputs.len() > MAX_ATTACHMENTS {
        return Err(ERR_TOO_MANY_ATTACHMENTS.into());
    }
    if inputs.is_empty() {
        return Ok((None, Vec::new()));
    }
    let prompt = prompt.ok_or("Automatic follow-ups cannot include attachments.")?;
    let mut expanded = None;
    let mut bytes: usize = 0;
    let mut media = Vec::new();
    for input in inputs {
        if !matches!(input.media_type.as_str(), FILE_TYPE | DIRECTORY_TYPE) {
            media.push(input);
            continue;
        }
        bytes = bytes.saturating_add(input.data.len());
        if bytes > MAX_CONTEXT_BYTES {
            return Err(TOO_LARGE.into());
        }
        let item = LocalContext::from_payload(
            &input.media_type,
            input.name.as_deref().unwrap_or_default(),
            input.data,
        )
        .map_err(|_| unsupported(input.media_type == DIRECTORY_TYPE))?;
        item.append_to(expanded.get_or_insert_with(|| prompt.to_owned()));
    }
    Ok((expanded, validate_media(media, bytes)?))
}
