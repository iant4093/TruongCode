//! Decode only attachments already embedded in a user message. Current
//! exports keep provenance separate from bytes. Earlier exports use data
//! URLs. Neither decoder can open a file or request remote content.
use super::super::{ALLOWED_IMAGE_TYPES, PDF_MEDIA_TYPE};
use super::{invalid, malformed, Deserialize, MessagePart, RawValue, TransferError};
use opencode_core::recording::{
    recording_kind, recording_mime_for_file, validate_recording_payload, RecordingError,
    MAX_ENCODED_RECORDING_LEN,
};

const M4V: &str = "video/x-m4v";

fn recording(mime: &str) -> bool {
    mime == M4V || recording_kind(mime).is_some()
}

// Keep the declared MIME until legacy data URLs have matched their exact
// prefix. Canonicalize only after checking the embedded video itself.
pub(super) fn validate_recording(mime: &mut String, data: &str) -> Result<usize, RecordingError> {
    if mime.as_str() != M4V {
        return validate_recording_payload(mime, data);
    }
    if data.len() > MAX_ENCODED_RECORDING_LEN {
        return Err(RecordingError::TooLarge);
    }
    let bytes = opencode_core::decode_base64(data).map_err(|_| RecordingError::Encoding)?;
    *mime = recording_mime_for_file("m4v", &bytes)?.to_owned();
    Ok(bytes.len())
}

#[derive(Deserialize)]
struct Source {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct File {
    name: Option<String>,
    data: Option<String>,
    mime: Option<String>,
    source: Option<Source>,
    #[serde(default)]
    synthetic: bool,
    #[serde(default)]
    ignored: bool,
    #[serde(default)]
    hidden: bool,
}

#[derive(Deserialize)]
struct LegacyFile {
    filename: Option<String>,
    url: Option<String>,
    mime: Option<String>,
    #[serde(rename = "messageID")]
    message: Option<String>,
    #[serde(rename = "sessionID")]
    session: Option<String>,
}

fn supported(mime: Option<String>) -> Option<String> {
    let mime = mime?.trim().to_ascii_lowercase();
    (mime == PDF_MEDIA_TYPE || ALLOWED_IMAGE_TYPES.contains(&mime.as_str()) || recording(&mime))
        .then_some(mime)
}

// The shared transfer validator checks the bytes, count, total size and
// display name after collecting the message. Never interpret source URI
// metadata as a fallback filename.
fn embedded(media_type: String, data: String, name: Option<String>) -> MessagePart {
    let name = name.filter(|s| !s.contains(['?', '#']) && !s.contains("://") && !s.chars().any(|c| matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')));
    if media_type == PDF_MEDIA_TYPE {
        MessagePart::Document {
            media_type,
            data,
            name,
        }
    } else if recording(&media_type) {
        MessagePart::Recording {
            media_type,
            data,
            name,
        }
    } else {
        MessagePart::Image {
            media_type,
            data,
            name,
        }
    }
}

pub(super) fn current(item: &RawValue) -> Result<Option<MessagePart>, TransferError> {
    let file: File = serde_json::from_str(item.get()).map_err(|_| malformed())?;
    if file.synthetic || file.ignored || file.hidden {
        return Ok(None);
    }
    // An export can omit the bytes (a media reference), or clear them
    // when sanitizing a transcript. Do not try to reconstruct either.
    let Some(data) = file.data.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let Some(mime) = supported(file.mime) else {
        return Ok(None);
    };
    if !matches!(
        file.source.as_ref().map(|source| source.kind.as_str()),
        Some("inline" | "uri")
    ) {
        return Err(invalid("invalid OpenCode attachment source"));
    }
    Ok(Some(embedded(mime, data, file.name)))
}

pub(super) fn legacy(
    item: &RawValue,
    session: &str,
    message: &str,
) -> Result<Option<MessagePart>, TransferError> {
    let file: LegacyFile = serde_json::from_str(item.get()).map_err(|_| malformed())?;
    let Some(mime) = supported(file.mime) else {
        return Ok(None);
    };
    let Some(mut url) = file.url.filter(|url| url.starts_with("data:")) else {
        return Ok(None);
    };
    if file.message.is_some_and(|id| id != message) || file.session.is_some_and(|id| id != session)
    {
        return Err(invalid("attachment belongs to another OpenCode message"));
    }
    let prefix = format!("data:{mime};base64,");
    if !url.starts_with(&prefix) {
        return Err(invalid(
            "invalid OpenCode attachment encoding or media type",
        ));
    }
    url.drain(..prefix.len());
    if url.is_empty() {
        return Ok(None);
    }
    Ok(Some(embedded(mime, url, file.filename)))
}
