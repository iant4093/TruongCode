//! Chat attachment validation and native reads for images, PDFs and recordings.
//!
//! The desktop host never trusts the WebView: every attachment is re-validated
//! here before it becomes a [`MessagePart::Image`](opencode_core::message::MessagePart::Image)
//! and [`MessagePart::Document`](opencode_core::message::MessagePart::Document)
//! or [`MessagePart::Recording`](opencode_core::message::MessagePart::Recording)
//! on the persisted user message. The rules are deliberately small and
//! explicit:
//!
//! * at most [`MAX_ATTACHMENTS`] files per message (including local text and folder listings);
//! * at most [`MAX_IMAGE_COUNT`] images, only [`ALLOWED_IMAGE_TYPES`]
//!   (`image/png`, `image/jpeg`, `image/webp`, `image/gif`);
//! * image data is raw base64 (no `data:` URL prefix), decoding to at most
//!   [`MAX_IMAGE_BYTES`] bytes per image and [`MAX_TOTAL_IMAGE_BYTES`] total;
//!   the decoded bytes must start with the magic signature of the declared
//!   MIME type (T34 rules, unchanged);
//! * PDFs are `application/pdf` only: strict padded base64, `%PDF-` magic in
//!   the leading 1024 bytes, at most [`MAX_PDF_BYTES`] per PDF (T115; rules
//!   live in [`opencode_core::document`]);
//! * recordings reuse the core container, per-message and byte limits,
//!   and never launch a player or external helper;
//! * all attachments together are capped at [`MAX_TOTAL_ATTACHMENT_BYTES`]
//!   (20 MiB raw, so a maximum-size message still fits the 32 MiB session
//!   export/import cap);
//! * `name` is a display hint only — path components, control characters and
//!   over-long names are stripped before persistence (PDF names fall back to
//!   `document.pdf`).
//!
//! `read_image_attachment` and `read_pdf_attachment` are local Tauri commands
//! only (the remote HTTP server does not expose them): each reads one
//! dialog-picked absolute path with the matching extension, verifies it is a
//! regular file within the size cap and returns base64 for staging. Nothing
//! here logs attachment data or paths.
//!
//! No external base64 crate is used (the workspace does not pin one), so the
//! image codec below is a self-contained standard-alphabet padded
//! implementation; PDF payloads reuse the strict decoder in
//! [`opencode_core::image`] via [`opencode_core::document`].

use std::fs::File;
use std::io::Read;
use std::path::Path;

use opencode_core::agent::{DocumentAttachment, ImageAttachment, UserAttachment};
use opencode_core::document::{
    sanitize_document_name, validate_document_payload, DocumentError, MAX_DOCUMENT_BYTES,
    MAX_MESSAGE_ATTACHMENTS, MAX_MESSAGE_IMAGES, MAX_MESSAGE_IMAGE_BYTES,
    MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES, MAX_MESSAGE_TOTAL_IMAGE_BYTES, PDF_MEDIA_TYPE,
};
use serde::{Deserialize, Serialize};

pub(crate) mod context;
pub(crate) mod recording;

/// Maximum number of attachments accepted on one user message.
pub const MAX_ATTACHMENTS: usize = MAX_MESSAGE_ATTACHMENTS;
/// Maximum number of images accepted on one user message (T34, unchanged).
pub const MAX_IMAGE_COUNT: usize = MAX_MESSAGE_IMAGES;
/// Maximum raw (decoded) bytes for one image: 8 MiB.
pub const MAX_IMAGE_BYTES: usize = MAX_MESSAGE_IMAGE_BYTES;
/// Maximum raw (decoded) bytes for all images on one message: 16 MiB.
pub const MAX_TOTAL_IMAGE_BYTES: usize = MAX_MESSAGE_TOTAL_IMAGE_BYTES;
/// Maximum raw (decoded) bytes for one PDF document: 16 MiB (T115).
pub const MAX_PDF_BYTES: usize = MAX_DOCUMENT_BYTES;
/// Maximum raw (decoded) bytes for all attachments on one message: 20 MiB.
pub const MAX_TOTAL_ATTACHMENT_BYTES: usize = MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES;
/// Allowed MIME types, in display order.
pub const ALLOWED_IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];
/// Maximum characters kept from a display filename hint.
const MAX_IMAGE_NAME_CHARS: usize = 200;
/// Base64 length of the largest accepted image, used to reject oversized
/// payloads before allocating a decode buffer.
const MAX_ENCODED_IMAGE_LEN: usize = MAX_IMAGE_BYTES.div_ceil(3) * 4;

/// Short user-facing validation messages (shared with the composer toasts).
pub const ERR_IMAGE_TYPE: &str = "Only PNG, JPEG, WebP or GIF images.";
/// Unsupported non-image attachment type.
pub const ERR_ATTACHMENT_TYPE: &str = "Choose a supported image, PDF, audio or video file.";
pub const ERR_IMAGE_TOO_LARGE: &str = "Image is too large (max 8 MB).";
pub const ERR_PDF_TOO_LARGE: &str = "PDF is too large (max 16 MB).";
pub const ERR_TOO_MANY_IMAGES: &str = "You can attach up to 4 images.";
pub const ERR_TOO_MANY_ATTACHMENTS: &str = "You can attach up to 8 files.";
pub const ERR_TOTAL_TOO_LARGE: &str = "Attached images are too large together (max 16 MB).";
pub const ERR_ATTACHMENTS_TOO_LARGE: &str = "Attached files are too large together (max 20 MB).";

/// One media, text or folder attachment sent with `send_prompt` from the WebView.
///
/// `data` is raw UTF-8 for text and listings, standard base64 without a URL
/// prefix for media. `name` is
/// an optional display filename hint, never a path. Wire field names are
/// snake_case, matching the other DTO payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentInput {
    pub media_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub data: String,
}

/// Result of `read_image_attachment`: a validated image ready to stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadImageAttachment {
    pub media_type: String,
    pub name: String,
    pub data: String,
    /// Raw decoded byte count (for the composer's size label and total cap).
    pub size: u64,
}

/// Result of `read_pdf_attachment` (T115): a validated PDF ready to stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadPdfAttachment {
    pub media_type: String,
    pub name: String,
    pub data: String,
    /// Raw decoded byte count (for the composer's size label and total cap).
    pub size: u64,
}

/// Map a [`DocumentError`] to the short user-facing IPC error copy.
fn pdf_error(error: DocumentError) -> String {
    match error {
        DocumentError::UnsupportedMediaType => ERR_ATTACHMENT_TYPE.to_owned(),
        other => other.user_message().to_owned(),
    }
}

/// Validate media only. Session import must never treat text as binary media.
///
/// An empty slice is valid and returns an empty vector (text-only sends are
/// unchanged). Every error is a short, clean user-facing string. Borrowed
/// callers clone the inputs first; the `send_prompt` hot path uses
/// [`validate_attachments_owned`] to move the (potentially multi-megabyte)
/// base64 strings instead of cloning them.
pub fn validate_attachments(inputs: &[AttachmentInput]) -> Result<Vec<UserAttachment>, String> {
    validate_attachments_owned(inputs.to_vec())
}

/// T63: owned variant of [`validate_attachments`] — identical validation,
/// but the base64 payloads are moved into the resulting [`UserAttachment`]s
/// instead of being cloned (one fewer multi-MiB allocation/copy per image on
/// the `send_prompt` path).
pub fn validate_attachments_owned(
    inputs: Vec<AttachmentInput>,
) -> Result<Vec<UserAttachment>, String> {
    validate_media(inputs, 0)
}

fn validate_media(
    inputs: Vec<AttachmentInput>,
    context_bytes: usize,
) -> Result<Vec<UserAttachment>, String> {
    if inputs.len() > MAX_ATTACHMENTS {
        return Err(ERR_TOO_MANY_ATTACHMENTS.to_owned());
    }
    let mut attachments = Vec::with_capacity(inputs.len());
    let mut image_count: usize = 0;
    let mut recordings = 0;
    let mut image_bytes: usize = 0;
    let mut total_bytes = context_bytes;
    for input in inputs {
        let media_type = input.media_type.trim().to_ascii_lowercase();
        if media_type == PDF_MEDIA_TYPE {
            let decoded_len =
                validate_document_payload(&media_type, &input.data).map_err(pdf_error)?;
            total_bytes = total_bytes.saturating_add(decoded_len);
            if total_bytes > MAX_TOTAL_ATTACHMENT_BYTES {
                return Err(ERR_ATTACHMENTS_TOO_LARGE.to_owned());
            }
            let name = sanitize_document_name(input.name.as_deref());
            attachments.push(UserAttachment::Document(DocumentAttachment {
                media_type: PDF_MEDIA_TYPE.to_owned(),
                data: input.data,
                name: Some(name),
            }));
            continue;
        }
        if media_type.starts_with("audio/") || media_type.starts_with("video/") {
            recordings += 1;
            if recordings > opencode_core::recording::MAX_MESSAGE_RECORDINGS {
                return Err(recording::TOO_MANY.into());
            }
            let (part, size) = recording::validate(&media_type, input)?;
            total_bytes = total_bytes.saturating_add(size);
            if total_bytes > MAX_TOTAL_ATTACHMENT_BYTES {
                return Err(ERR_ATTACHMENTS_TOO_LARGE.into());
            }
            attachments.push(part);
            continue;
        }
        if !ALLOWED_IMAGE_TYPES.contains(&media_type.as_str()) {
            return Err(if media_type.starts_with("image/") {
                ERR_IMAGE_TYPE
            } else {
                ERR_ATTACHMENT_TYPE
            }
            .to_owned());
        }
        image_count += 1;
        if image_count > MAX_IMAGE_COUNT {
            return Err(ERR_TOO_MANY_IMAGES.to_owned());
        }
        if input.data.trim().is_empty() {
            return Err("Image data is empty.".to_owned());
        }
        // Reject oversized payloads before decoding so a hostile WebView
        // cannot make the host allocate an unbounded buffer.
        if input.data.len() > MAX_ENCODED_IMAGE_LEN {
            return Err(ERR_IMAGE_TOO_LARGE.to_owned());
        }
        let decoded = decode_base64(&input.data)?;
        if decoded.is_empty() {
            return Err("Image data is empty.".to_owned());
        }
        if decoded.len() > MAX_IMAGE_BYTES {
            return Err(ERR_IMAGE_TOO_LARGE.to_owned());
        }
        if image_mime_for_bytes(&decoded) != Some(media_type.as_str()) {
            return Err("Image data does not match its declared type.".to_owned());
        }
        image_bytes = image_bytes.saturating_add(decoded.len());
        if image_bytes > MAX_TOTAL_IMAGE_BYTES {
            return Err(ERR_TOTAL_TOO_LARGE.to_owned());
        }
        total_bytes = total_bytes.saturating_add(decoded.len());
        if total_bytes > MAX_TOTAL_ATTACHMENT_BYTES {
            return Err(ERR_ATTACHMENTS_TOO_LARGE.to_owned());
        }
        attachments.push(UserAttachment::Image(ImageAttachment {
            media_type,
            data: input.data,
            name: sanitize_display_name(input.name.as_deref()),
        }));
    }
    Ok(attachments)
}

/// Opening a named pipe for reading can block before we get to the size
/// check. Reject special files first, then verify the opened handle as well.
fn open_attachment(path: &Path, kind: &str) -> Result<(File, u64), String> {
    let read_error = |error| format!("Could not read the selected {kind}: {error}");
    let not_regular = || format!("The selected {kind} is not a regular file.");
    if !path.symlink_metadata().map_err(read_error)?.is_file() {
        return Err(not_regular());
    }
    let file = File::open(path).map_err(read_error)?;
    let metadata = file.metadata().map_err(read_error)?;
    if !metadata.is_file() {
        return Err(not_regular());
    }
    Ok((file, metadata.len()))
}

/// Read one dialog-selected image file into a validated attachment.
///
/// Only absolute paths with a PNG/JPEG/WebP/GIF extension are accepted; the
/// target must be a regular file within [`MAX_IMAGE_BYTES`] and its bytes must
/// match the extension's MIME type. This command is intentionally local-only:
/// it is registered in the Tauri invoke handler and is not exposed by the
/// remote HTTP server.
pub fn read_image_attachment(path: &str) -> Result<ReadImageAttachment, String> {
    if path.trim().is_empty() {
        return Err("Image path is required.".to_owned());
    }
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err("Image path must be absolute.".to_owned());
    }
    let Some(media_type) = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .and_then(|extension| mime_for_extension(&extension))
    else {
        return Err(ERR_IMAGE_TYPE.to_owned());
    };

    let (file, declared_size) = open_attachment(path, "image")?;
    if declared_size == 0 {
        return Err("Image file is empty.".to_owned());
    }
    if declared_size > MAX_IMAGE_BYTES as u64 {
        return Err(ERR_IMAGE_TOO_LARGE.to_owned());
    }

    // Cap the read itself (the file could grow between stat and read).
    let mut bytes = Vec::with_capacity(declared_size as usize);
    file.take(MAX_IMAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read the selected image: {error}"))?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(ERR_IMAGE_TOO_LARGE.to_owned());
    }
    if bytes.is_empty() {
        return Err("Image file is empty.".to_owned());
    }
    if image_mime_for_bytes(&bytes) != Some(media_type) {
        return Err("Image data does not match its file type.".to_owned());
    }

    let name = sanitize_display_name(path.file_name().and_then(|name| name.to_str()))
        .unwrap_or_else(|| "image".to_owned());
    let size = bytes.len() as u64;
    Ok(ReadImageAttachment {
        media_type: media_type.to_owned(),
        name,
        data: encode_base64(&bytes),
        size,
    })
}

/// Read one dialog-selected PDF file into a validated attachment (T115).
///
/// Only absolute paths with a `.pdf` extension are accepted; the target must
/// be a regular file within [`MAX_PDF_BYTES`] and its bytes must carry a
/// `%PDF-` header (`1.x` / `2.0`) within the leading 1024 bytes. This command
/// is intentionally local-only: it is registered in the Tauri invoke handler
/// and is not exposed by the remote HTTP server. PDF bytes are never logged.
pub fn read_pdf_attachment(path: &str) -> Result<ReadPdfAttachment, String> {
    if path.trim().is_empty() {
        return Err("PDF path is required.".to_owned());
    }
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err("PDF path must be absolute.".to_owned());
    }
    let has_pdf_extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"));
    if !has_pdf_extension {
        return Err(ERR_ATTACHMENT_TYPE.to_owned());
    }

    let (file, declared_size) = open_attachment(path, "PDF")?;
    if declared_size == 0 {
        return Err("PDF file is empty.".to_owned());
    }
    if declared_size > MAX_PDF_BYTES as u64 {
        return Err(ERR_PDF_TOO_LARGE.to_owned());
    }

    // Cap the read itself (the file could grow between stat and read).
    let mut bytes = Vec::with_capacity(declared_size as usize);
    file.take(MAX_PDF_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read the selected PDF: {error}"))?;
    if bytes.len() > MAX_PDF_BYTES {
        return Err(ERR_PDF_TOO_LARGE.to_owned());
    }
    if bytes.is_empty() {
        return Err("PDF file is empty.".to_owned());
    }
    if !opencode_core::document::is_pdf_bytes(&bytes) {
        return Err("PDF data is not a valid PDF document.".to_owned());
    }

    let name = sanitize_document_name(path.file_name().and_then(|name| name.to_str()));
    let size = bytes.len() as u64;
    Ok(ReadPdfAttachment {
        media_type: PDF_MEDIA_TYPE.to_owned(),
        name,
        data: encode_base64(&bytes),
        size,
    })
}

/// Map a lowercase file extension to the allowed image MIME type.
fn mime_for_extension(extension: &str) -> Option<&'static str> {
    match extension {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

/// MIME type implied by the first bytes of an image, if any.
fn image_mime_for_bytes(bytes: &[u8]) -> Option<&'static str> {
    const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.starts_with(&PNG_SIGNATURE) {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// Normalize an optional display filename hint: take only the basename,
/// strip control characters, trim and bound the length. Returns `None` when
/// nothing usable remains.
pub fn sanitize_display_name(name: Option<&str>) -> Option<String> {
    let raw = name?.trim();
    if raw.is_empty() {
        return None;
    }
    let basename = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let cleaned: String = basename
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_IMAGE_NAME_CHARS)
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_owned())
    }
}

// ---------------------------------------------------------------------------
// Base64 (standard alphabet, padded) — no new dependency required.
// ---------------------------------------------------------------------------

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Invalid-byte sentinel in the decode lookup table.
const BASE64_INVALID: u8 = 0xFF;

/// 256-entry ASCII → 6-bit-value table (`BASE64_INVALID` for everything else,
/// including padding and whitespace). Turns the per-character branch ladder of
/// the original decoder into one indexed load per base64 character.
const BASE64_DECODE: [u8; 256] = {
    let mut table = [BASE64_INVALID; 256];
    let mut index = 0usize;
    while index < 64 {
        table[BASE64_ALPHABET[index] as usize] = index as u8;
        index += 1;
    }
    table
};

/// Encode bytes as standard padded base64.
pub fn encode_base64(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = u32::from(chunk.get(1).copied().unwrap_or(0));
        let third = u32::from(chunk.get(2).copied().unwrap_or(0));
        let combined = (first << 16) | (second << 8) | third;
        encoded.push(BASE64_ALPHABET[((combined >> 18) & 0x3F) as usize] as char);
        encoded.push(BASE64_ALPHABET[((combined >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            encoded.push(BASE64_ALPHABET[((combined >> 6) & 0x3F) as usize] as char);
        } else {
            encoded.push('=');
        }
        if chunk.len() > 2 {
            encoded.push(BASE64_ALPHABET[(combined & 0x3F) as usize] as char);
        } else {
            encoded.push('=');
        }
    }
    encoded
}

fn invalid_base64() -> String {
    "Image data is not valid base64.".to_owned()
}

/// Decode standard padded base64 strictly.
///
/// Rejects whitespace/URL-safe characters, a length that is not a multiple of
/// four, misplaced padding and invalid alphabet characters. Returns a clean
/// validation message on failure.
///
/// T63: table-driven hot loop — the previous per-character `match` ladder
/// dominated `validate_attachments` (≈70–85 ms for a 9 MiB payload in a
/// release build); the decoded bytes, padding rules and error message are
/// unchanged.
pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if !bytes.len().is_multiple_of(4) {
        return Err(invalid_base64());
    }
    let mut decoded = Vec::with_capacity(bytes.len() / 4 * 3);
    let quad_count = bytes.len() / 4;
    let last_index = quad_count - 1;
    for (index, quad) in bytes.chunks_exact(4).enumerate() {
        let is_last = index == last_index;
        let &[first, second, third, fourth] = quad else {
            return Err(invalid_base64());
        };
        // `=` maps to BASE64_INVALID, so padding in the first two positions is
        // rejected here together with every other non-alphabet byte.
        let val0 = u32::from(BASE64_DECODE[usize::from(first)]);
        let val1 = u32::from(BASE64_DECODE[usize::from(second)]);
        let invalid = u32::from(BASE64_INVALID);
        if val0 == invalid || val1 == invalid {
            return Err(invalid_base64());
        }
        if third == b'=' {
            // Two padding characters: only the final quad, and both `=`.
            if fourth != b'=' || !is_last {
                return Err(invalid_base64());
            }
            let combined = (val0 << 18) | (val1 << 12);
            decoded.push(((combined >> 16) & 0xFF) as u8);
            continue;
        }
        let val2 = u32::from(BASE64_DECODE[usize::from(third)]);
        if val2 == invalid {
            return Err(invalid_base64());
        }
        if fourth == b'=' {
            // One padding character: only the final quad.
            if !is_last {
                return Err(invalid_base64());
            }
            let combined = (val0 << 18) | (val1 << 12) | (val2 << 6);
            decoded.push(((combined >> 16) & 0xFF) as u8);
            decoded.push(((combined >> 8) & 0xFF) as u8);
            continue;
        }
        let val3 = u32::from(BASE64_DECODE[usize::from(fourth)]);
        if val3 == invalid {
            return Err(invalid_base64());
        }
        let combined = (val0 << 18) | (val1 << 12) | (val2 << 6) | val3;
        decoded.push(((combined >> 16) & 0xFF) as u8);
        decoded.push(((combined >> 8) & 0xFF) as u8);
        decoded.push((combined & 0xFF) as u8);
    }
    Ok(decoded)
}

#[cfg(test)]
pub(crate) const M4V_SAMPLE: &[u8] = b"\0\0\0\x10ftypM4V \0\0\0\0\0\0\0\x2cmoov\0\0\0\x24trak\0\0\0\x1cmdia\0\0\0\x14hdlr\0\0\0\0\0\0\0\0vide\0\0\0\x09mdatx";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m4v_picker_drop_and_send_share_the_same_video_check() {
        let dir = tempfile::tempdir().unwrap();
        let leaf = "Demo.m4V";
        let path = dir.path().canonicalize().unwrap().join(leaf);
        std::fs::write(&path, M4V_SAMPLE).unwrap();
        let encoded = opencode_core::encode_base64(M4V_SAMPLE);
        let picked =
            serde_json::to_value(recording::read(path.to_str().unwrap()).unwrap()).unwrap();
        let dropped = serde_json::to_value(recording::inspect(leaf, &encoded).unwrap()).unwrap();
        let metadata =
            serde_json::json!({"name":leaf, "media_type":"video/mp4", "size":M4V_SAMPLE.len()});
        assert_eq!(dropped, metadata);
        let mut expected = metadata;
        expected["data"] = serde_json::json!(encoded);
        assert_eq!(picked, expected);
        let send = |mime: &str, data: &str| {
            validate_attachments_owned(vec![input(mime, Some(leaf), data.to_owned())])
        };
        assert!(matches!(send("video/mp4", &encoded).unwrap().as_slice(),
            [UserAttachment::Recording(file)] if file.name.as_deref() == Some(leaf)
                && file.media_type == "video/mp4" && file.data == encoded));
        for mime in ["video/x-m4v", "audio/mp4", "video/quicktime"] {
            assert!(send(mime, &encoded).is_err());
        }
        for brand in [b"qt  ", b"M4A ", b"heic"] {
            let mut changed = M4V_SAMPLE.to_vec();
            changed[8..12].copy_from_slice(brand);
            std::fs::write(&path, &changed).unwrap();
            let data = opencode_core::encode_base64(&changed);
            assert!(recording::read(path.to_str().unwrap()).is_err());
            assert!(recording::inspect(leaf, &data).is_err());
            assert!(send("video/mp4", &data).is_err());
            assert!(send("video/quicktime", &data).is_err());
        }
    }

    const PNG_HEADER: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

    fn png_bytes(extra: usize) -> Vec<u8> {
        let mut bytes = PNG_HEADER.to_vec();
        bytes.extend(std::iter::repeat_n(0u8, extra));
        bytes
    }

    fn input(media_type: &str, name: Option<&str>, data: String) -> AttachmentInput {
        AttachmentInput {
            media_type: media_type.to_owned(),
            name: name.map(str::to_owned),
            data,
        }
    }

    fn image_attachments(attachments: &[UserAttachment]) -> Vec<&ImageAttachment> {
        attachments
            .iter()
            .filter_map(|attachment| match attachment {
                UserAttachment::Image(image) => Some(image),
                UserAttachment::Document(_) | UserAttachment::Recording(_) => None,
            })
            .collect()
    }

    fn document_attachments(attachments: &[UserAttachment]) -> Vec<&DocumentAttachment> {
        attachments
            .iter()
            .filter_map(|attachment| match attachment {
                UserAttachment::Document(document) => Some(document),
                UserAttachment::Image(_) | UserAttachment::Recording(_) => None,
            })
            .collect()
    }

    #[test]
    fn base64_matches_rfc4648_vectors_and_round_trips_binary() {
        for (raw, expected) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(encode_base64(raw), expected);
            assert_eq!(decode_base64(expected).expect("decode vector"), raw);
        }
        let all_bytes: Vec<u8> = (0..=255u8).collect();
        let encoded = encode_base64(&all_bytes);
        assert_eq!(
            decode_base64(&encoded).expect("decode all bytes"),
            all_bytes
        );
    }

    #[test]
    fn base64_rejects_invalid_input_strictly() {
        for bad in [
            "Zg",       // length not a multiple of 4
            "Zg=",      // padded length is not a multiple of 4
            "Z g==",    // whitespace
            "Zg===",    // too much padding
            "Zg==Zg==", // padding on a non-final quad
            "=Zg=",     // padding before data
            "Z===",     // padding in the second position
            "Zm9!",     // invalid alphabet character
            "Zm9-_w==", // URL-safe alphabet is not accepted
            "Zg==",     // sanity: this one is valid (asserted separately below)
        ] {
            if bad == "Zg==" {
                assert_eq!(decode_base64(bad).expect("Zg== is valid"), b"f");
                continue;
            }
            assert!(
                decode_base64(bad).is_err(),
                "expected `{bad}` to be rejected as invalid base64"
            );
        }
        assert!(decode_base64("").expect("empty decodes").is_empty());
    }

    #[test]
    fn table_decoder_keeps_padding_and_alphabet_edges_strict() {
        // Valid one/two/three-byte final quads and the non-canonical bits that
        // the original decoder also accepted.
        for (encoded, expected) in [
            ("AA==", vec![0u8]),
            ("AAA=", vec![0u8, 0u8]),
            ("AAAA", vec![0u8, 0u8, 0u8]),
            ("/w==", vec![0xFFu8]),
            ("//8=", vec![0xFFu8, 0xFFu8]),
            ("///9", vec![0xFFu8, 0xFFu8, 0xFD]),
            ("Zg==", b"f".to_vec()),
            ("Zm8=", b"fo".to_vec()),
            ("Zm9v", b"foo".to_vec()),
        ] {
            assert_eq!(
                decode_base64(encoded).expect("valid edge vector"),
                expected,
                "decoding {encoded}"
            );
        }
        for bad in [
            "A===",     // padding in the second position
            "AA=A",     // padding followed by data
            "AAA==",    // length not a multiple of four
            "AA==AAAA", // padding on a non-final quad
            "AAAA====", // padding starts a new quad
            "====",     // only padding
            "A A=",     // whitespace
            "AAAA\n",   // trailing newline
            "AAAA\0",   // trailing NUL (length)
            "AAAA-___", // URL-safe alphabet
        ] {
            assert!(
                decode_base64(bad).is_err(),
                "expected `{bad:?}` to be rejected as invalid base64"
            );
        }
        // A payload that is valid base64 but decodes to an invalid length in a
        // non-final quad with padding is rejected as well.
        assert!(decode_base64("AA==AAAA").is_err());
    }

    #[test]
    fn valid_attachments_round_trip_to_core_image_attachments() {
        let data = encode_base64(&png_bytes(16));
        let validated = validate_attachments(&[
            input("image/png", Some("red.png"), data.clone()),
            input(
                "IMAGE/JPEG",
                None,
                encode_base64(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00]),
            ),
        ])
        .expect("valid attachments");
        assert!(validated
            .iter()
            .all(|attachment| matches!(attachment, UserAttachment::Image(_))));
        let images = image_attachments(&validated);
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].media_type, "image/png");
        assert_eq!(images[0].data, data);
        assert_eq!(images[0].name.as_deref(), Some("red.png"));
        assert_eq!(images[1].media_type, "image/jpeg");
        assert!(images[1].name.is_none());
        assert!(validate_attachments(&[]).expect("empty is fine").is_empty());
    }

    #[test]
    fn validation_enforces_type_count_size_base64_and_magic() {
        let png = encode_base64(&png_bytes(4));
        assert_eq!(
            validate_attachments(&[input("image/svg+xml", None, png.clone())]).unwrap_err(),
            ERR_IMAGE_TYPE
        );
        assert_eq!(
            validate_attachments(&[input("image/png", None, String::new())]).unwrap_err(),
            "Image data is empty."
        );
        assert_eq!(
            validate_attachments(&[input("image/png", None, "not-base64!!".to_owned())])
                .unwrap_err(),
            "Image data is not valid base64."
        );
        // Valid base64 of non-PNG bytes declared as PNG.
        assert_eq!(
            validate_attachments(&[input(
                "image/png",
                None,
                encode_base64(b"plain text not an image")
            )])
            .unwrap_err(),
            "Image data does not match its declared type."
        );
        // A JPEG body declared as PNG is rejected by the signature check.
        assert_eq!(
            validate_attachments(&[input(
                "image/png",
                None,
                encode_base64(&[0xFF, 0xD8, 0xFF, 0xE0])
            )])
            .unwrap_err(),
            "Image data does not match its declared type."
        );

        let five = vec![input("image/png", None, png.clone()); 5];
        assert_eq!(
            validate_attachments(&five).unwrap_err(),
            ERR_TOO_MANY_IMAGES
        );

        // Oversized raw bytes are rejected after decode...
        let oversized = encode_base64(&png_bytes(MAX_IMAGE_BYTES));
        assert_eq!(
            validate_attachments(&[input("image/png", None, oversized)]).unwrap_err(),
            ERR_IMAGE_TOO_LARGE
        );
        // ...and an over-long base64 string is rejected before decoding.
        let huge_data = "A".repeat(MAX_ENCODED_IMAGE_LEN + 4);
        assert_eq!(
            validate_attachments(&[input("image/png", None, huge_data)]).unwrap_err(),
            ERR_IMAGE_TOO_LARGE
        );
    }

    #[test]
    fn validation_enforces_the_total_size_bound() {
        let max_image = encode_base64(&png_bytes(MAX_IMAGE_BYTES - PNG_HEADER.len()));
        let tiny = encode_base64(&png_bytes(8));
        let three = [
            input("image/png", Some("a.png"), max_image.clone()),
            input("image/png", Some("b.png"), max_image),
            input("image/png", Some("c.png"), tiny),
        ];
        assert_eq!(
            validate_attachments(&three).unwrap_err(),
            ERR_TOTAL_TOO_LARGE
        );
        // Exactly two max images (16 MiB) are allowed.
        let two = [
            input(
                "image/png",
                Some("a.png"),
                encode_base64(&png_bytes(MAX_IMAGE_BYTES - PNG_HEADER.len())),
            ),
            input(
                "image/png",
                Some("b.png"),
                encode_base64(&png_bytes(MAX_IMAGE_BYTES - PNG_HEADER.len())),
            ),
        ];
        assert_eq!(
            validate_attachments(&two)
                .expect("16 MiB total allowed")
                .len(),
            2
        );
    }

    #[test]
    fn owned_validation_matches_borrowed_and_moves_payloads() {
        let png = encode_base64(&png_bytes(24));
        let inputs = vec![
            input("image/png", Some("red.png"), png.clone()),
            input(
                "image/jpeg",
                Some("photo.jpg"),
                encode_base64(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00]),
            ),
        ];
        let borrowed = validate_attachments(&inputs).expect("borrowed valid");
        let owned = validate_attachments_owned(inputs.clone()).expect("owned valid");
        assert_eq!(borrowed, owned);
        let owned_images = image_attachments(&owned);
        assert_eq!(owned_images[0].data, png);
        assert_eq!(owned_images[0].name.as_deref(), Some("red.png"));

        // Every error path produces the same clean message.
        let bad_cases = vec![
            vec![input("image/svg+xml", None, png.clone())],
            vec![input("image/png", None, String::new())],
            vec![input("image/png", None, "not-base64!!".to_owned())],
            vec![input("image/png", None, encode_base64(b"plain text"))],
            vec![input(
                "image/png",
                None,
                "A".repeat(MAX_ENCODED_IMAGE_LEN + 4),
            )],
            vec![input("image/png", None, png.clone()); 5],
        ];
        for bad in bad_cases {
            let borrowed_error = validate_attachments(&bad).expect_err("borrowed rejects");
            let owned_error = validate_attachments_owned(bad).expect_err("owned rejects");
            assert_eq!(borrowed_error, owned_error);
        }

        // Total cap still applies to the owned path (two 8 MiB images + 1 byte).
        let max_image = encode_base64(&png_bytes(MAX_IMAGE_BYTES - PNG_HEADER.len()));
        let tiny = encode_base64(&png_bytes(8));
        let three = vec![
            input("image/png", Some("a.png"), max_image.clone()),
            input("image/png", Some("b.png"), max_image),
            input("image/png", Some("c.png"), tiny),
        ];
        assert_eq!(
            validate_attachments_owned(three).unwrap_err(),
            ERR_TOTAL_TOO_LARGE
        );
    }

    #[test]
    fn display_names_strip_paths_controls_and_bound_length() {
        assert_eq!(
            sanitize_display_name(Some("red.png")).as_deref(),
            Some("red.png")
        );
        assert_eq!(
            sanitize_display_name(Some("C:\\Users\\me\\Pictures\\cat.jpg")).as_deref(),
            Some("cat.jpg")
        );
        assert_eq!(
            sanitize_display_name(Some("/tmp/../secret/photo.webp")).as_deref(),
            Some("photo.webp")
        );
        assert_eq!(sanitize_display_name(Some("   ")), None);
        assert_eq!(sanitize_display_name(Some("dir/")), None);
        assert_eq!(sanitize_display_name(None), None);
        let long = format!("{}.png", "x".repeat(500));
        assert_eq!(
            sanitize_display_name(Some(&long)).map(|name| name.chars().count()),
            Some(MAX_IMAGE_NAME_CHARS)
        );
        assert_eq!(
            sanitize_display_name(Some("bad\u{0000}\nname.png")).as_deref(),
            Some("badname.png")
        );
    }

    #[test]
    fn read_image_attachment_validates_extension_regular_file_size_and_magic() {
        let dir = tempfile::tempdir().expect("temp dir");
        let png_path = dir.path().join("red.png");
        let bytes = png_bytes(24);
        std::fs::write(&png_path, &bytes).expect("write png");

        let read = read_image_attachment(png_path.to_str().expect("utf8 path")).expect("read png");
        assert_eq!(read.media_type, "image/png");
        assert_eq!(read.name, "red.png");
        assert_eq!(read.size, bytes.len() as u64);
        assert_eq!(
            decode_base64(&read.data).expect("decode returned data"),
            bytes
        );

        // Non-image extension, relative path and missing path are clean errors.
        let text_path = dir.path().join("notes.txt");
        std::fs::write(&text_path, b"hello").expect("write text");
        assert_eq!(
            read_image_attachment(text_path.to_str().expect("path")).unwrap_err(),
            ERR_IMAGE_TYPE
        );
        assert_eq!(
            read_image_attachment("relative/red.png").unwrap_err(),
            "Image path must be absolute."
        );
        assert_eq!(
            read_image_attachment("  ").unwrap_err(),
            "Image path is required."
        );
        let missing = dir.path().join("missing.png");
        assert!(read_image_attachment(missing.to_str().expect("path"))
            .unwrap_err()
            .starts_with("Could not read the selected image:"));

        // A directory named like an image is not a regular file.
        let directory = dir.path().join("folder.png");
        std::fs::create_dir(&directory).expect("create dir");
        assert_eq!(
            read_image_attachment(directory.to_str().expect("path")).unwrap_err(),
            "The selected image is not a regular file."
        );

        // Wrong magic for the extension.
        let fake_png = dir.path().join("fake.png");
        std::fs::write(&fake_png, b"this is not a png").expect("write fake");
        assert_eq!(
            read_image_attachment(fake_png.to_str().expect("path")).unwrap_err(),
            "Image data does not match its file type."
        );

        // Empty and oversized files are rejected before reading/decoding.
        let empty = dir.path().join("empty.png");
        std::fs::write(&empty, b"").expect("write empty");
        assert_eq!(
            read_image_attachment(empty.to_str().expect("path")).unwrap_err(),
            "Image file is empty."
        );
        let large = dir.path().join("large.png");
        let mut large_bytes = PNG_HEADER.to_vec();
        large_bytes.resize(MAX_IMAGE_BYTES + 1, 0);
        std::fs::write(&large, &large_bytes).expect("write large");
        assert_eq!(
            read_image_attachment(large.to_str().expect("path")).unwrap_err(),
            ERR_IMAGE_TOO_LARGE
        );
    }

    #[test]
    fn read_image_attachment_supports_jpeg_gif_and_webp_signatures() {
        let dir = tempfile::tempdir().expect("temp dir");
        for (name, bytes, mime) in [
            (
                "a.jpg",
                &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10][..],
                "image/jpeg",
            ),
            ("b.gif", b"GIF89a\x01\x00".as_slice(), "image/gif"),
            (
                "c.webp",
                b"RIFF\x10\x00\x00\x00WEBPVP8 ".as_slice(),
                "image/webp",
            ),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).expect("write image");
            let read = read_image_attachment(path.to_str().expect("path")).expect("read image");
            assert_eq!(read.media_type, mime);
            assert_eq!(read.name, name);
            assert_eq!(decode_base64(&read.data).expect("decode"), bytes);
        }
    }

    // ------------------------------------------------------------------
    // T115 — PDF document attachments
    // ------------------------------------------------------------------

    const MINIMAL_PDF: &[u8] = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\ntrailer\n<<>>\n%%EOF\n";

    fn pdf_bytes(extra: usize) -> Vec<u8> {
        let mut bytes = MINIMAL_PDF.to_vec();
        bytes.resize(bytes.len() + extra, b' ');
        bytes
    }

    #[test]
    fn pdf_attachments_validate_and_stage_alongside_images_in_order() {
        let pdf = encode_base64(MINIMAL_PDF);
        let validated = validate_attachments(&[
            input("image/png", Some("red.png"), encode_base64(&png_bytes(8))),
            input(
                " APPLICATION/PDF ",
                Some("../../escaped/Quarterly Report.pdf"),
                pdf.clone(),
            ),
            input("application/pdf", None, pdf.clone()),
        ])
        .expect("valid mixed attachments");
        assert_eq!(validated.len(), 3);
        assert!(matches!(&validated[0], UserAttachment::Image(_)));
        let documents = document_attachments(&validated);
        assert_eq!(documents.len(), 2);
        assert_eq!(documents[0].media_type, "application/pdf");
        assert_eq!(documents[0].data, pdf);
        // Path components are stripped from the display name.
        assert_eq!(documents[0].name.as_deref(), Some("Quarterly Report.pdf"));
        // Missing names fall back to document.pdf.
        assert_eq!(documents[1].name.as_deref(), Some("document.pdf"));

        // Long PDF names are capped at 120 chars; control chars are stripped.
        let long = format!("{}.pdf", "p".repeat(400));
        let validated = validate_attachments(&[
            input("application/pdf", Some(&long), pdf.clone()),
            input(
                "application/pdf",
                Some("bad\u{0000}\nname.pdf"),
                pdf.clone(),
            ),
        ])
        .expect("name sanitization");
        let documents = document_attachments(&validated);
        assert_eq!(documents[0].name.as_deref().map(str::len), Some(120));
        assert_eq!(documents[1].name.as_deref(), Some("badname.pdf"));

        // Mixed cap: 4 images + 4 PDFs = 8 attachments allowed.
        let png = encode_base64(&png_bytes(8));
        let mut eight = Vec::new();
        for _ in 0..4 {
            eight.push(input("image/png", Some("a.png"), png.clone()));
            eight.push(input("application/pdf", Some("a.pdf"), pdf.clone()));
        }
        let validated = validate_attachments(&eight).expect("8 mixed attachments allowed");
        assert_eq!(image_attachments(&validated).len(), 4);
        assert_eq!(document_attachments(&validated).len(), 4);

        // 9 attachments exceed the combined cap.
        let mut nine = eight.clone();
        nine.push(input("application/pdf", Some("i.pdf"), pdf.clone()));
        assert_eq!(
            validate_attachments(&nine).unwrap_err(),
            ERR_TOO_MANY_ATTACHMENTS
        );

        // Five images still hit the unchanged T34 image cap.
        let five_images = vec![input("image/png", Some("a.png"), png.clone()); 5];
        assert_eq!(
            validate_attachments(&five_images).unwrap_err(),
            ERR_TOO_MANY_IMAGES
        );
    }

    #[test]
    fn pdf_validation_enforces_type_strict_base64_magic_and_caps() {
        let pdf = encode_base64(MINIMAL_PDF);
        // Only exact application/pdf is routed to the PDF validator.
        assert_eq!(
            validate_attachments(&[input("application/x-pdf", None, pdf.clone())]).unwrap_err(),
            ERR_ATTACHMENT_TYPE
        );
        assert_eq!(
            validate_attachments(&[input("text/plain", None, pdf.clone())]).unwrap_err(),
            ERR_ATTACHMENT_TYPE
        );
        assert_eq!(
            validate_attachments(&[input("application/pdf", None, String::new())]).unwrap_err(),
            "PDF data is empty."
        );
        assert_eq!(
            validate_attachments(&[input("application/pdf", None, "not-base64!!".to_owned())])
                .unwrap_err(),
            "PDF data is not valid base64."
        );
        // Whitespace / unpadded base64 is rejected strictly.
        assert_eq!(
            validate_attachments(&[input("application/pdf", None, "JVBERi0xLjQ".to_owned())])
                .unwrap_err(),
            "PDF data is not valid base64."
        );
        // Extension is irrelevant: a PNG or plain text declared as PDF is
        // rejected by the `%PDF-` magic check.
        assert_eq!(
            validate_attachments(&[input(
                "application/pdf",
                Some("fake.pdf"),
                encode_base64(b"this is not a PDF")
            )])
            .unwrap_err(),
            "PDF data is not a valid PDF document."
        );
        assert_eq!(
            validate_attachments(&[input(
                "application/pdf",
                Some("fake.pdf"),
                encode_base64(&png_bytes(8))
            )])
            .unwrap_err(),
            "PDF data is not a valid PDF document."
        );

        // Exactly 16 MiB is accepted; 16 MiB + 1 is rejected.
        let exact = encode_base64(&pdf_bytes(MAX_PDF_BYTES - MINIMAL_PDF.len()));
        let validated = validate_attachments(&[input("application/pdf", None, exact)])
            .expect("exact PDF cap allowed");
        assert_eq!(validated.len(), 1);
        let over = encode_base64(&pdf_bytes(MAX_PDF_BYTES - MINIMAL_PDF.len() + 1));
        assert_eq!(
            validate_attachments(&[input("application/pdf", None, over)]).unwrap_err(),
            ERR_PDF_TOO_LARGE
        );
        // Over-long base64 is rejected before decoding.
        let huge = "A".repeat(MAX_PDF_BYTES.div_ceil(3) * 4 + 4);
        assert_eq!(
            validate_attachments(&[input("application/pdf", None, huge)]).unwrap_err(),
            ERR_PDF_TOO_LARGE
        );
    }

    #[test]
    fn combined_attachment_cap_limits_images_plus_pdfs_to_twenty_mebibytes() {
        // 8 MiB image + 12 MiB PDF = exactly 20 MiB → allowed.
        let max_image = encode_base64(&png_bytes(MAX_IMAGE_BYTES - PNG_HEADER.len()));
        let twelve_mib_pdf = encode_base64(&pdf_bytes(12 * 1024 * 1024 - MINIMAL_PDF.len()));
        let at_cap = [
            input("image/png", Some("a.png"), max_image.clone()),
            input("application/pdf", Some("b.pdf"), twelve_mib_pdf.clone()),
        ];
        assert_eq!(
            validate_attachments(&at_cap)
                .expect("20 MiB combined allowed")
                .len(),
            2
        );
        // One extra byte of PDF pushes the combined total over 20 MiB.
        let mut over = at_cap.to_vec();
        let mut one_more = MINIMAL_PDF.to_vec();
        one_more.push(b' ');
        over.push(input(
            "application/pdf",
            Some("c.pdf"),
            encode_base64(&one_more),
        ));
        assert_eq!(
            validate_attachments(&over).unwrap_err(),
            ERR_ATTACHMENTS_TOO_LARGE
        );
        // A 16 MiB PDF plus an 8 MiB image exceeds the combined bound even
        // though each is individually within its per-file cap.
        let sixteen_mib_pdf = encode_base64(&pdf_bytes(MAX_PDF_BYTES - MINIMAL_PDF.len()));
        assert_eq!(
            validate_attachments(&[
                input("application/pdf", Some("big.pdf"), sixteen_mib_pdf),
                input("image/png", Some("big.png"), max_image),
            ])
            .unwrap_err(),
            ERR_ATTACHMENTS_TOO_LARGE
        );
        // The T34 image-only total cap (16 MiB) is unchanged: two max images
        // fit.
        let two_max = [
            input(
                "image/png",
                Some("a.png"),
                encode_base64(&png_bytes(MAX_IMAGE_BYTES - PNG_HEADER.len())),
            ),
            input(
                "image/png",
                Some("b.png"),
                encode_base64(&png_bytes(MAX_IMAGE_BYTES - PNG_HEADER.len())),
            ),
        ];
        assert_eq!(
            validate_attachments(&two_max).expect("16 MiB images").len(),
            2
        );
    }

    #[cfg(unix)]
    #[test]
    fn pickers_reject_symlinks_even_with_valid_target_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("other");
        let pdf = dir.path().join("link.pdf");
        let png = dir.path().join("link.png");
        std::fs::write(&target, MINIMAL_PDF).unwrap();
        std::os::unix::fs::symlink(&target, &pdf).unwrap();
        assert_eq!(
            read_pdf_attachment(pdf.to_str().unwrap()).unwrap_err(),
            "The selected PDF is not a regular file."
        );
        std::fs::write(&target, png_bytes(8)).unwrap();
        std::os::unix::fs::symlink(&target, &png).unwrap();
        assert_eq!(
            read_image_attachment(png.to_str().unwrap()).unwrap_err(),
            "The selected image is not a regular file."
        );
    }

    #[test]
    #[cfg(unix)]
    fn pdf_file_picker_rejects_special_files_before_opening_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("socket.pdf");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        assert_eq!(
            read_pdf_attachment(path.to_str().unwrap()).unwrap_err(),
            "The selected PDF is not a regular file."
        );
    }

    #[test]
    fn read_pdf_attachment_validates_extension_regular_file_size_and_magic() {
        let dir = tempfile::tempdir().expect("temp dir");
        let pdf_path = dir.path().join("report.pdf");
        std::fs::write(&pdf_path, MINIMAL_PDF).expect("write pdf");
        let read = read_pdf_attachment(pdf_path.to_str().expect("utf8 path")).expect("read pdf");
        assert_eq!(read.media_type, "application/pdf");
        assert_eq!(read.name, "report.pdf");
        assert_eq!(read.size, MINIMAL_PDF.len() as u64);
        assert_eq!(
            decode_base64(&read.data).expect("decode returned data"),
            MINIMAL_PDF
        );

        // Upper-case extension is accepted.
        let upper = dir.path().join("UPPER.PDF");
        std::fs::write(&upper, MINIMAL_PDF).expect("write upper pdf");
        assert_eq!(
            read_pdf_attachment(upper.to_str().expect("path"))
                .expect("read upper")
                .name,
            "UPPER.PDF"
        );

        // Non-PDF extension, relative path, blank path and missing file errors.
        let text_path = dir.path().join("notes.txt");
        std::fs::write(&text_path, b"hello").expect("write text");
        assert_eq!(
            read_pdf_attachment(text_path.to_str().expect("path")).unwrap_err(),
            ERR_ATTACHMENT_TYPE
        );
        assert_eq!(
            read_pdf_attachment("relative/report.pdf").unwrap_err(),
            "PDF path must be absolute."
        );
        assert_eq!(
            read_pdf_attachment("  ").unwrap_err(),
            "PDF path is required."
        );
        let missing = dir.path().join("missing.pdf");
        assert!(read_pdf_attachment(missing.to_str().expect("path"))
            .unwrap_err()
            .starts_with("Could not read the selected PDF:"));

        // A directory named like a PDF is not a regular file.
        let folder = dir.path().join("folder.pdf");
        std::fs::create_dir(&folder).expect("create dir");
        assert_eq!(
            read_pdf_attachment(folder.to_str().expect("path")).unwrap_err(),
            "The selected PDF is not a regular file."
        );

        // Empty files, fake PDFs and oversized files are rejected.
        let empty = dir.path().join("empty.pdf");
        std::fs::write(&empty, b"").expect("write empty");
        assert_eq!(
            read_pdf_attachment(empty.to_str().expect("path")).unwrap_err(),
            "PDF file is empty."
        );
        let fake = dir.path().join("fake.pdf");
        std::fs::write(&fake, b"this is not a pdf").expect("write fake");
        assert_eq!(
            read_pdf_attachment(fake.to_str().expect("path")).unwrap_err(),
            "PDF data is not a valid PDF document."
        );
        let large = dir.path().join("large.pdf");
        let mut large_bytes = MINIMAL_PDF.to_vec();
        large_bytes.resize(MAX_PDF_BYTES + 1, b' ');
        std::fs::write(&large, &large_bytes).expect("write large");
        assert_eq!(
            read_pdf_attachment(large.to_str().expect("path")).unwrap_err(),
            ERR_PDF_TOO_LARGE
        );
    }

    #[test]
    fn pdf_magic_may_follow_leading_junk_within_the_first_1024_bytes() {
        let mut valid = vec![b' '; 500];
        valid.extend_from_slice(MINIMAL_PDF);
        let encoded = encode_base64(&valid);
        let validated = validate_attachments(&[input("application/pdf", None, encoded)])
            .expect("header within 1024 bytes accepted");
        assert_eq!(validated.len(), 1);

        // A `%PDF-` header beyond the 1024-byte window is not a PDF.
        let mut late = vec![b' '; 1024];
        late.extend_from_slice(MINIMAL_PDF);
        assert_eq!(
            validate_attachments(&[input("application/pdf", None, encode_base64(&late))])
                .unwrap_err(),
            "PDF data is not a valid PDF document."
        );
        // PDF 2.0 is accepted; a fake version suffix is not.
        assert!(validate_attachments(&[input(
            "application/pdf",
            None,
            encode_base64(b"%PDF-2.0\n%%EOF\n")
        )])
        .is_ok());
        assert_eq!(
            validate_attachments(&[input(
                "application/pdf",
                None,
                encode_base64(b"%PDF-3.0\n%%EOF\n")
            )])
            .unwrap_err(),
            "PDF data is not a valid PDF document."
        );
    }
}
