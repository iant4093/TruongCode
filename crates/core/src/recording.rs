//! Typed, user-selected inline recordings. Validate at the file boundary,
//! again on IPC/import and when emitting a provider request. These are
//! bounded signature and container checks, not a decoder or a player.
use crate::{decode_base64, RecordingInput};

mod container;
#[cfg(test)]
mod tests;

pub const MAX_RECORDING_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_ENCODED_RECORDING_LEN: usize = MAX_RECORDING_BYTES.div_ceil(3) * 4;
pub const MAX_MESSAGE_RECORDINGS: usize = 4;

/// Keep optional tool results below the limit for explicit user prompts.
pub const MAX_TOOL_RECORDING_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_TURN_TOOL_RECORDINGS: usize = 2;
pub const MAX_TURN_TOOL_RECORDING_BYTES: usize = 6 * 1024 * 1024;

/// Validate the route's accepted MIME and reject a large encoded file
/// before decoding. Only canonical media declarations reach the wire.
pub fn tool_recording_size(input: RecordingInput, mime: &str, data: &str) -> Option<usize> {
    if !input.permits(mime) || data.len() > MAX_TOOL_RECORDING_BYTES.div_ceil(3) * 4 {
        return None;
    }
    validate_recording_payload(mime, data)
        .ok()
        .filter(|&bytes| bytes <= MAX_TOOL_RECORDING_BYTES)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RecordingError {
    #[error("Unsupported audio or video format.")]
    Unsupported,
    #[error("Audio or video is too large (16 MiB per file).")]
    TooLarge,
    #[error("Audio or video data is empty or does not match the file type.")]
    Invalid,
    #[error("Audio or video data is not valid base64.")]
    Encoding,
}

/// Match the configured provider, model and full serving endpoint. Never
/// infer permission from the model name alone or a gateway alias.
pub fn direct_recording_input(
    provider: &str,
    endpoint: &str,
    model: &str,
) -> Option<RecordingInput> {
    match (provider, endpoint.trim_end_matches('/'), model) {
        ("openai", "https://api.openai.com/v1/responses", "gpt-6.3-astra") => {
            Some(RecordingInput::Audio)
        }
        (
            "google",
            "https://generativelanguage.googleapis.com/v1beta/openai"
            | "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
            | "https://generativelanguage.googleapis.com/v1beta/interactions",
            "gemini-4-neon"
            | "gemini-helium"
            | "gemini-4-hydrogen"
            | "gemini-4-carbon"
            | "gemini-4-argon"
            | "gemini-3.8-flash"
            | "gemini-3.6-flash"
            | "gemini-3.5-flash"
            | "gemini-3.5-flash-lite"
            | "gemini-3.1-flash-lite",
        ) => Some(RecordingInput::AudioVideo),
        _ => None,
    }
}

// Canonical MIME, kind, filename suffix. Providers may need a different
// spelling on the wire, but that spelling never enters stored messages.
const FORMATS: &[(&str, &str, &str)] = &[
    ("audio/wav", "audio", "wav"),
    ("audio/mpeg", "audio", "mp3"),
    ("audio/mp4", "audio", "m4a"),
    ("audio/ogg", "audio", "ogg"),
    ("audio/flac", "audio", "flac"),
    ("audio/webm", "audio", "weba"),
    ("video/mp4", "video", "mp4"),
    ("video/quicktime", "video", "mov"),
    ("video/webm", "video", "webm"),
];

/// Return the default canonical media type. Use recording_mime_for_file
/// when bytes are available, since WebM can also contain audio only.
pub fn recording_mime_for_extension(extension: &str) -> Option<&'static str> {
    if extension.eq_ignore_ascii_case("m4v") {
        return Some("video/mp4");
    }
    FORMATS
        .iter()
        .find(|(_, _, ext)| extension.eq_ignore_ascii_case(ext))
        .map(|f| f.0)
}

pub fn recording_kind(mime: &str) -> Option<&'static str> {
    FORMATS
        .iter()
        .find(|(media, _, _)| *media == mime)
        .map(|f| f.1)
}

/// Return a bounded basename, never a supplied directory or control code.
pub fn sanitize_recording_name(mime: &str, name: Option<&str>) -> String {
    let raw = name.unwrap_or_default();
    // A URL or a data URI supplied by an import is not a display name.
    // Keep ordinary drive prefixes while rejecting schemes and streams.
    let path = match raw.as_bytes() {
        [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic() => &raw[3..],
        _ => raw,
    };
    let basename = if path.contains([':', '?', '#']) {
        ""
    } else {
        path
    };
    let clean = basename.rsplit(['/', '\\']).next().unwrap_or_default().chars()
        .filter(|ch| !ch.is_control() && !matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(crate::document::MAX_DOCUMENT_NAME_CHARS)
        .collect::<String>();
    match clean.trim() {
        "" | "." | ".." => FORMATS
            .iter()
            .find(|(media, _, _)| *media == mime)
            .map_or_else(
                || "recording".to_owned(),
                |(_, kind, ext)| format!("{kind}.{ext}"),
            ),
        safe => safe.to_owned(),
    }
}

/// Check an MPEG-4 video container up to the 32 MiB local preview limit.
/// This checks the file type, video track and media data without decoding
/// codecs. Attachment callers must still enforce the smaller input budget.
pub fn is_mp4_video(bytes: &[u8]) -> bool {
    bytes.len() <= 32 * 1024 * 1024 && container::mp4_video(bytes)
}

/// Require the requested file type and a matching container signature.
/// WebM files from a microphone often have the generic .webm extension.
pub fn recording_mime_for_file(
    extension: &str,
    bytes: &[u8],
) -> Result<&'static str, RecordingError> {
    let mime = recording_mime_for_extension(extension).ok_or(RecordingError::Unsupported)?;
    if extension.eq_ignore_ascii_case("m4v") {
        if bytes.len() > MAX_RECORDING_BYTES {
            return Err(RecordingError::TooLarge);
        }
        return is_mp4_video(bytes)
            .then_some(mime)
            .ok_or(RecordingError::Invalid);
    }
    if mime == "video/webm" && bytes.len() <= MAX_RECORDING_BYTES {
        return container::webm(bytes).ok_or(RecordingError::Invalid);
    }
    validate_recording_bytes(mime, bytes)?;
    Ok(mime)
}

pub fn validate_recording_bytes(mime: &str, bytes: &[u8]) -> Result<(), RecordingError> {
    if bytes.len() > MAX_RECORDING_BYTES {
        return Err(RecordingError::TooLarge);
    }
    let valid = match mime {
        "audio/wav" => {
            bytes.starts_with(b"RIFF")
                && bytes.get(8..12) == Some(b"WAVE")
                && bytes.len() > 36
                && bytes[12..].windows(4).any(|marker| marker == b"fmt ")
                && bytes[12..].windows(4).any(|marker| marker == b"data")
        }
        "audio/mpeg" => container::mp3(bytes),
        "audio/ogg" => container::ogg(bytes),
        "audio/flac" => {
            bytes.starts_with(b"fLaC")
                && bytes.len() > 42
                && bytes[4] & 0x7f == 0
                && bytes[5..8] == [0, 0, 34]
        }
        "audio/mp4" | "video/mp4" | "video/quicktime" => container::iso(bytes) == Some(mime),
        "audio/webm" | "video/webm" => container::webm(bytes) == Some(mime),
        _ => return Err(RecordingError::Unsupported),
    };
    valid.then_some(()).ok_or(RecordingError::Invalid)
}

/// Strict standard base64 only. Bound before decoding and again after
/// decoding, since the final padded group can contain one to three bytes.
pub fn validate_recording_payload(mime: &str, data: &str) -> Result<usize, RecordingError> {
    recording_kind(mime).ok_or(RecordingError::Unsupported)?;
    if data.len() > MAX_ENCODED_RECORDING_LEN {
        return Err(RecordingError::TooLarge);
    }
    let bytes = decode_base64(data).map_err(|_| RecordingError::Encoding)?;
    validate_recording_bytes(mime, &bytes)?;
    Ok(bytes.len())
}
