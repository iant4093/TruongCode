//! T75 — shared image payload validation for tool-result images.
//!
//! Tools are not trusted: the runner (and the session importer) re-validate
//! every image a tool attaches before it is persisted, emitted or sent to a
//! provider. The rules mirror the T34 user-attachment rules but are slightly
//! tighter for tool results so a misbehaving tool cannot balloon the
//! transcript or provider request:
//!
//! * at most [`MAX_TOOL_RESULT_IMAGES`] images per tool result;
//! * only [`ALLOWED_IMAGE_TYPES`] (`image/png`, `image/jpeg`, `image/webp`,
//!   `image/gif`);
//! * raw standard base64 (no `data:` URL prefix, no whitespace), strictly
//!   decoded to at most [`MAX_TOOL_RESULT_IMAGE_BYTES`] per image and
//!   [`MAX_TOOL_RESULT_TOTAL_IMAGE_BYTES`] per tool result;
//! * the decoded bytes must start with the magic signature of the declared
//!   MIME type;
//! * `name` is a display hint only — path components, control characters and
//!   over-long names are stripped.
//!
//! This module also carries the self-contained base64 codec (the workspace
//! does not pin a base64 crate) used by the desktop screenshot tool to encode
//! its PNG/JPEG bytes and by validation to decode.

use crate::message::ToolResultImage;

/// Maximum number of images accepted on one tool result.
pub const MAX_TOOL_RESULT_IMAGES: usize = 4;
/// Maximum raw (decoded) bytes for one tool-result image: 4 MiB.
pub const MAX_TOOL_RESULT_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum raw (decoded) bytes for all images on one tool result: 8 MiB.
pub const MAX_TOOL_RESULT_TOTAL_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Allowed MIME types, in display order.
pub const ALLOWED_IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];
/// Maximum characters kept from a display filename hint.
pub const MAX_IMAGE_NAME_CHARS: usize = 200;
/// Base64 length of the largest accepted image, used to reject oversized
/// payloads before allocating a decode buffer.
pub const MAX_ENCODED_TOOL_IMAGE_LEN: usize = MAX_TOOL_RESULT_IMAGE_BYTES.div_ceil(3) * 4;

/// Why a tool-result image (or user-supplied image payload) was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImageError {
    #[error("only PNG, JPEG, WebP or GIF images are supported")]
    UnsupportedMediaType,
    #[error("image data is empty")]
    Empty,
    #[error("image data is not valid base64")]
    InvalidBase64,
    #[error("image exceeds the 4 MiB per-image limit")]
    TooLarge,
    #[error("image data does not match its declared type")]
    MimeMismatch,
    #[error("too many images (max 4 per tool result)")]
    TooMany,
    #[error("images exceed the 8 MiB total limit for one tool result")]
    TotalTooLarge,
}

/// Outcome of sanitizing tool-supplied images: the accepted (normalized)
/// images plus one human-readable note per dropped image.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SanitizedToolImages {
    pub images: Vec<ToolResultImage>,
    pub notes: Vec<String>,
}

/// Normalize a display filename hint: keep only the basename, strip control
/// characters, trim and cap the length. Returns `None` when nothing usable is
/// left. Never a filesystem path.
pub fn sanitize_image_name(name: Option<&str>) -> Option<String> {
    let raw = name?;
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw)
        .chars()
        .filter(|character| !character.is_control())
        .collect::<String>();
    let trimmed = base.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_IMAGE_NAME_CHARS).collect())
}

/// MIME type implied by the first bytes of an image, if any.
pub fn image_mime_for_bytes(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// Validate one image and return its normalized copy plus decoded byte size.
///
/// The base64 string is kept verbatim (already canonical, whitespace-free).
pub fn validate_tool_result_image(
    image: &ToolResultImage,
) -> Result<(ToolResultImage, usize), ImageError> {
    let media_type = image.media_type.trim().to_ascii_lowercase();
    if !ALLOWED_IMAGE_TYPES.contains(&media_type.as_str()) {
        return Err(ImageError::UnsupportedMediaType);
    }
    if image.data.trim().is_empty() {
        return Err(ImageError::Empty);
    }
    if image.data.len() > MAX_ENCODED_TOOL_IMAGE_LEN {
        return Err(ImageError::TooLarge);
    }
    let decoded = decode_base64(&image.data).map_err(|_| ImageError::InvalidBase64)?;
    if decoded.is_empty() {
        return Err(ImageError::Empty);
    }
    if decoded.len() > MAX_TOOL_RESULT_IMAGE_BYTES {
        return Err(ImageError::TooLarge);
    }
    if image_mime_for_bytes(&decoded) != Some(media_type.as_str()) {
        return Err(ImageError::MimeMismatch);
    }
    let normalized = ToolResultImage {
        media_type,
        data: image.data.clone(),
        name: sanitize_image_name(image.name.as_deref()),
    };
    Ok((normalized, decoded.len()))
}

/// Strict validation for import/persistence paths: every image must be valid
/// and the count/size caps must hold. Returns the total decoded byte count.
pub fn validate_tool_result_images(images: &[ToolResultImage]) -> Result<usize, ImageError> {
    if images.len() > MAX_TOOL_RESULT_IMAGES {
        return Err(ImageError::TooMany);
    }
    let mut total = 0usize;
    for image in images {
        let (_, bytes) = validate_tool_result_image(image)?;
        total = total.saturating_add(bytes);
        if total > MAX_TOOL_RESULT_TOTAL_IMAGE_BYTES {
            return Err(ImageError::TotalTooLarge);
        }
    }
    Ok(total)
}

/// Sanitize untrusted tool-supplied images: drop invalid entries, enforce the
/// count and total-size caps, normalize media type/name, and describe every
/// dropped image in `notes` so the runner can tell the model what happened.
pub fn sanitize_tool_result_images(images: Vec<ToolResultImage>) -> SanitizedToolImages {
    let mut kept: Vec<ToolResultImage> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut total = 0usize;
    for (index, image) in images.into_iter().enumerate() {
        let position = index + 1;
        match validate_tool_result_image(&image) {
            Err(error) => notes.push(format!("image {position}: {error}")),
            Ok((normalized, bytes)) => {
                if kept.len() >= MAX_TOOL_RESULT_IMAGES {
                    notes.push(format!(
                        "image {position}: too many images (max {MAX_TOOL_RESULT_IMAGES} per tool result)"
                    ));
                    continue;
                }
                if total.saturating_add(bytes) > MAX_TOOL_RESULT_TOTAL_IMAGE_BYTES {
                    notes.push(format!(
                        "image {position}: images exceed the 8 MiB total limit for one tool result"
                    ));
                    continue;
                }
                total = total.saturating_add(bytes);
                kept.push(normalized);
            }
        }
    }
    SanitizedToolImages {
        images: kept,
        notes,
    }
}

/// One-line transcript marker for a tool-result image (`[image]` or
/// `[image: name]`), used by the TUI and text-only fallbacks.
pub fn image_label(image: &ToolResultImage) -> String {
    match image
        .name
        .as_deref()
        .map(str::trim)
        .filter(|candidate| !candidate.is_empty())
    {
        Some(name) => format!("[image: {name}]"),
        None => "[image]".to_owned(),
    }
}

/// Append `[image omitted: …]` notes to a tool output string. Returns the
/// original output untouched when there are no notes.
pub fn append_image_notes(output: &str, notes: &[String]) -> String {
    if notes.is_empty() {
        return output.to_owned();
    }
    let mut combined = output.to_owned();
    for note in notes {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str("[image omitted: ");
        combined.push_str(note);
        combined.push(']');
    }
    combined
}

// ---------------------------------------------------------------------------
// Self-contained base64 (standard alphabet, padded, strict)
// ---------------------------------------------------------------------------

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encode bytes as standard padded base64.
pub fn encode_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        out.push(BASE64_ALPHABET[(first >> 2) as usize] as char);
        out.push(BASE64_ALPHABET[(((first & 0x03) << 4) | (second >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(BASE64_ALPHABET[(((second & 0x0f) << 2) | (third >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64_ALPHABET[(third & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_sextet(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Strictly decode standard padded base64: length must be a multiple of four,
/// only the final quantum may carry `=` padding, no whitespace or URL-safe
/// characters, and unused trailing bits must be zero.
pub fn decode_base64(input: &str) -> Result<Vec<u8>, ImageError> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return Err(ImageError::Empty);
    }
    if !bytes.len().is_multiple_of(4) {
        return Err(ImageError::InvalidBase64);
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let quanta = bytes.len() / 4;
    for (quantum_index, chunk) in bytes.chunks_exact(4).enumerate() {
        let is_last = quantum_index + 1 == quanta;
        let mut values = [0u8; 4];
        let mut padding = 0usize;
        for (index, &byte) in chunk.iter().enumerate() {
            if byte == b'=' {
                if !is_last || index < 2 {
                    return Err(ImageError::InvalidBase64);
                }
                padding += 1;
                values[index] = 0;
            } else {
                if padding > 0 {
                    return Err(ImageError::InvalidBase64);
                }
                values[index] = base64_sextet(byte).ok_or(ImageError::InvalidBase64)?;
            }
        }
        match padding {
            2 => {
                if values[1] & 0x0f != 0 {
                    return Err(ImageError::InvalidBase64);
                }
                out.push((values[0] << 2) | (values[1] >> 4));
            }
            1 => {
                if values[2] & 0x03 != 0 {
                    return Err(ImageError::InvalidBase64);
                }
                out.push((values[0] << 2) | (values[1] >> 4));
                out.push((values[1] << 4) | (values[2] >> 2));
            }
            _ => {
                out.push((values[0] << 2) | (values[1] >> 4));
                out.push((values[1] << 4) | (values[2] >> 2));
                out.push((values[2] << 6) | values[3]);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_BYTES: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D',
        b'R',
    ];

    fn png_image(name: Option<&str>) -> ToolResultImage {
        ToolResultImage {
            media_type: "image/png".to_owned(),
            data: encode_base64(PNG_BYTES),
            name: name.map(str::to_owned),
        }
    }

    #[test]
    fn base64_matches_rfc4648_vectors_and_round_trips() {
        for (raw, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(encode_base64(raw.as_bytes()), encoded, "encode {raw:?}");
            if !raw.is_empty() {
                assert_eq!(decode_base64(encoded).expect("decode"), raw.as_bytes());
            }
        }
        let binary: Vec<u8> = (0u8..=255).collect();
        assert_eq!(
            decode_base64(&encode_base64(&binary)).expect("binary roundtrip"),
            binary
        );
    }

    #[test]
    fn base64_rejects_invalid_input_strictly() {
        for bad in [
            "Zg=", "Zg===", "Z===", "Zg==Zg==", "Z g==", "Zg==\n",
            "Zh==", // non-canonical trailing bits
            "Zm9=", // non-canonical trailing bits
            "!!!!", "Zm9v-_==",
        ] {
            assert!(decode_base64(bad).is_err(), "should reject {bad:?}");
        }
        assert!(matches!(decode_base64(""), Err(ImageError::Empty)));
    }

    #[test]
    fn mime_sniffing_recognizes_the_four_allowed_types() {
        assert_eq!(image_mime_for_bytes(PNG_BYTES), Some("image/png"));
        assert_eq!(
            image_mime_for_bytes(&[0xff, 0xd8, 0xff, 0xe0]),
            Some("image/jpeg")
        );
        assert_eq!(image_mime_for_bytes(b"GIF89a...."), Some("image/gif"));
        assert_eq!(
            image_mime_for_bytes(b"RIFF\x00\x00\x00\x00WEBPVP8 "),
            Some("image/webp")
        );
        assert_eq!(image_mime_for_bytes(b"hello"), None);
    }

    #[test]
    fn valid_image_passes_and_names_are_sanitized() {
        let (normalized, bytes) =
            validate_tool_result_image(&png_image(Some("../../etc/shots/browser.png")))
                .expect("valid png");
        assert_eq!(bytes, PNG_BYTES.len());
        assert_eq!(normalized.name.as_deref(), Some("browser.png"));
        let long = format!("{}.png", "a".repeat(400));
        assert_eq!(
            sanitize_image_name(Some(&long)).map(|name| name.chars().count()),
            Some(MAX_IMAGE_NAME_CHARS)
        );
        assert_eq!(sanitize_image_name(Some(" \u{0007} ")), None);
    }

    #[test]
    fn rejects_bad_mime_base64_magic_and_oversize() {
        let mut svg = png_image(None);
        svg.media_type = "image/svg+xml".to_owned();
        assert!(matches!(
            validate_tool_result_image(&svg),
            Err(ImageError::UnsupportedMediaType)
        ));

        let mut bad = png_image(None);
        bad.data = "not base64!!".to_owned();
        assert!(matches!(
            validate_tool_result_image(&bad),
            Err(ImageError::InvalidBase64)
        ));

        let mut mismatch = png_image(None);
        mismatch.media_type = "image/jpeg".to_owned();
        assert!(matches!(
            validate_tool_result_image(&mismatch),
            Err(ImageError::MimeMismatch)
        ));

        let mut huge = png_image(None);
        huge.data = "A".repeat(MAX_ENCODED_TOOL_IMAGE_LEN + 4);
        assert!(matches!(
            validate_tool_result_image(&huge),
            Err(ImageError::TooLarge)
        ));

        let mut empty = png_image(None);
        empty.data = "  ".to_owned();
        assert!(matches!(
            validate_tool_result_image(&empty),
            Err(ImageError::Empty)
        ));
    }

    #[test]
    fn sanitize_keeps_first_four_valid_images_and_notes_the_rest() {
        let mut inputs = vec![png_image(Some("a.png")); 6];
        let mut bad = png_image(Some("bad.png"));
        bad.data = "%%%".to_owned();
        inputs.insert(1, bad);
        let sanitized = sanitize_tool_result_images(inputs);
        assert_eq!(sanitized.images.len(), MAX_TOOL_RESULT_IMAGES);
        assert_eq!(sanitized.notes.len(), 3, "{:?}", sanitized.notes);
        assert!(sanitized.notes[0].contains("image 2:"));
        assert!(sanitized.notes[1].contains("image 6:"));
        assert!(sanitized.notes[2].contains("image 7:"));
        // The sanitized image is normalized (lowercase MIME, basename name).
        assert_eq!(sanitized.images[0].name.as_deref(), Some("a.png"));
    }

    #[test]
    fn sanitize_enforces_total_size_cap() {
        // Two images just under the per-image cap exceed the 8 MiB total.
        let mut big = PNG_BYTES.to_vec();
        big.resize(MAX_TOOL_RESULT_IMAGE_BYTES - 8, 0);
        let image = ToolResultImage {
            media_type: "image/png".to_owned(),
            data: encode_base64(&big),
            name: None,
        };
        let sanitized = sanitize_tool_result_images(vec![image.clone(), image.clone(), image]);
        assert_eq!(sanitized.images.len(), 2);
        assert_eq!(sanitized.notes.len(), 1);
        assert!(sanitized.notes[0].contains("total limit"));
    }

    #[test]
    fn append_image_notes_leaves_plain_output_untouched() {
        assert_eq!(append_image_notes("hello", &[]), "hello");
        assert_eq!(
            append_image_notes("hello", &["image 1: bad".to_owned()]),
            "hello\n[image omitted: image 1: bad]"
        );
        assert_eq!(
            append_image_notes("", &["x".to_owned()]),
            "[image omitted: x]"
        );
    }
}
