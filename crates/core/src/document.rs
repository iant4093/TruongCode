//! T115 — shared PDF document attachment rules.
//!
//! PDF chat attachments are re-validated by every host that accepts them (the
//! desktop composer/IPC, session import/export and the CLI transfer path).
//! The rules are deliberately small and explicit:
//!
//! * `media_type` is exactly `application/pdf`;
//! * `data` is raw standard padded base64 (no `data:` URL prefix, no
//!   whitespace) decoding to at most [`MAX_DOCUMENT_BYTES`] (16 MiB);
//! * the decoded bytes carry a `%PDF-` header (`1.x` / `2.0`) within the first
//!   [`PDF_MAGIC_WINDOW_BYTES`] bytes — the PDF spec allows leading junk, so a
//!   strict offset-0 check would reject valid files;
//! * `name` is a display hint only: paths are reduced to the basename, control
//!   characters are stripped, the length is capped at
//!   [`MAX_DOCUMENT_NAME_CHARS`] and an unusable name falls back to
//!   [`DEFAULT_DOCUMENT_NAME`].
//!
//! Message-level attachment caps shared by the desktop and CLI paths live here
//! too: at most [`MAX_MESSAGE_ATTACHMENTS`] files per message of which at most
//! [`MAX_MESSAGE_IMAGES`] may be images, at most
//! [`MAX_MESSAGE_IMAGE_BYTES`] per image, [`MAX_MESSAGE_TOTAL_IMAGE_BYTES`] for
//! all images (the T34 rules, unchanged), [`MAX_DOCUMENT_BYTES`] per PDF and
//! [`MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES`] across images, PDFs and recordings combined. The
//! combined bound is chosen so a maximum-size valid message (20 MiB raw →
//! ≈26.7 MiB base64) still fits inside the 32 MiB session export/import cap.
//! There is no OCR, no PDF text extraction and no page-level handling: the
//! decoded bytes are carried inline base64 to the provider.

use crate::image::{decode_base64, ImageError};

/// The only MIME type accepted for [`crate::message::MessagePart::Document`].
pub const PDF_MEDIA_TYPE: &str = "application/pdf";
/// Maximum raw (decoded) bytes for one PDF document: 16 MiB.
pub const MAX_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum characters kept from a PDF display filename.
pub const MAX_DOCUMENT_NAME_CHARS: usize = 120;
/// Fallback display name when a PDF carries no usable filename.
pub const DEFAULT_DOCUMENT_NAME: &str = "document.pdf";
/// The `%PDF-` header must appear within the first 1024 bytes (PDF spec).
pub const PDF_MAGIC_WINDOW_BYTES: usize = 1024;
/// Base64 length of the largest accepted PDF, checked before decoding.
pub const MAX_ENCODED_DOCUMENT_LEN: usize = MAX_DOCUMENT_BYTES.div_ceil(3) * 4;

/// Maximum attachments (images, PDFs and recordings) accepted on one user message.
pub const MAX_MESSAGE_ATTACHMENTS: usize = 8;
/// Maximum image attachments on one user message (T34, unchanged).
pub const MAX_MESSAGE_IMAGES: usize = 4;
/// Maximum raw bytes for one image attachment: 8 MiB (T34, unchanged).
pub const MAX_MESSAGE_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Maximum raw bytes for all images on one message: 16 MiB (T34, unchanged).
pub const MAX_MESSAGE_TOTAL_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum raw bytes for all attachments (images, PDFs and recordings) on one message: 20 MiB.
pub const MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;

/// Why a PDF document attachment was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DocumentError {
    #[error("only PDF documents (application/pdf) are supported")]
    UnsupportedMediaType,
    #[error("pdf data is empty")]
    Empty,
    #[error("pdf data is not valid base64")]
    InvalidBase64,
    #[error("pdf is too large (max 16 MB)")]
    TooLarge,
    #[error("pdf data is not a valid PDF document")]
    InvalidMagic,
}

impl DocumentError {
    /// Short, user-facing copy for the desktop composer / IPC toasts.
    pub fn user_message(&self) -> &'static str {
        match self {
            DocumentError::UnsupportedMediaType => "Only PDF documents are supported.",
            DocumentError::Empty => "PDF data is empty.",
            DocumentError::InvalidBase64 => "PDF data is not valid base64.",
            DocumentError::TooLarge => "PDF is too large (max 16 MB).",
            DocumentError::InvalidMagic => "PDF data is not a valid PDF document.",
        }
    }
}

/// Whether `bytes` look like a PDF document: a `%PDF-` header followed by
/// `1.` or `2.` within the first [`PDF_MAGIC_WINDOW_BYTES`] bytes.
pub fn is_pdf_bytes(bytes: &[u8]) -> bool {
    let window = &bytes[..bytes.len().min(PDF_MAGIC_WINDOW_BYTES)];
    let Some(offset) = window
        .windows(5)
        .position(|candidate| candidate == b"%PDF-")
    else {
        return false;
    };
    matches!(window.get(offset + 5), Some(b'1' | b'2'))
        && matches!(window.get(offset + 6), Some(b'.'))
}

/// Normalize a PDF display name: basename only, control characters stripped,
/// trimmed, capped at [`MAX_DOCUMENT_NAME_CHARS`], falling back to
/// [`DEFAULT_DOCUMENT_NAME`] when nothing usable remains. Never a path.
pub fn sanitize_document_name(name: Option<&str>) -> String {
    let Some(raw) = name else {
        return DEFAULT_DOCUMENT_NAME.to_owned();
    };
    let basename = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = basename
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_DOCUMENT_NAME_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        DEFAULT_DOCUMENT_NAME.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Validate one PDF attachment payload (strict MIME, padded base64, size cap,
/// `%PDF-` magic) and return the decoded byte count.
pub fn validate_document_payload(media_type: &str, data: &str) -> Result<usize, DocumentError> {
    decode_document(media_type, data).map(|decoded| decoded.len())
}

fn decode_document(media_type: &str, data: &str) -> Result<Vec<u8>, DocumentError> {
    if !media_type.trim().eq_ignore_ascii_case(PDF_MEDIA_TYPE) {
        return Err(DocumentError::UnsupportedMediaType);
    }
    if data.trim().is_empty() {
        return Err(DocumentError::Empty);
    }
    // Reject oversized payloads before decoding so a hostile caller cannot
    // make the host allocate an unbounded buffer.
    if data.len() > MAX_ENCODED_DOCUMENT_LEN {
        return Err(DocumentError::TooLarge);
    }
    let decoded = decode_base64(data).map_err(|error| match error {
        ImageError::Empty => DocumentError::Empty,
        ImageError::TooLarge => DocumentError::TooLarge,
        _ => DocumentError::InvalidBase64,
    })?;
    if decoded.is_empty() {
        return Err(DocumentError::Empty);
    }
    if decoded.len() > MAX_DOCUMENT_BYTES {
        return Err(DocumentError::TooLarge);
    }
    if !is_pdf_bytes(&decoded) {
        return Err(DocumentError::InvalidMagic);
    }
    Ok(decoded)
}

/// Untrusted PDF tool data is limited separately from explicit user uploads.
pub const MAX_TOOL_DOCUMENT_BYTES: usize = 4 * 1024 * 1024;
/// The live tool budget covers the entire turn, including parallel calls.
pub const MAX_TURN_TOOL_DOCUMENTS: usize = 2;
pub const MAX_TURN_TOOL_DOCUMENT_BYTES: usize = 6 * 1024 * 1024;

/// Syntactic bound on the server_tool identifiers used by dynamic MCP
/// calls. This is not a permission check. The dispatcher separately checks
/// the actual active tool's permission action before invoking it.
pub fn mcp_document_tool_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 3
        && bytes[1..bytes.len() - 1].contains(&b'_')
        && bytes
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

/// Only a dedicated whole-file read can opt into native PDF delivery.
/// A page or history request must never be widened to the original file.
pub fn native_pdf_read(arguments: &serde_json::Value) -> bool {
    arguments.as_object().is_some_and(|args| {
        args.len() == 2
            && args.get("native_pdf").and_then(serde_json::Value::as_bool) == Some(true)
            && args
                .get("path")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|path| {
                    !path.trim().is_empty()
                        && !path.starts_with("history://")
                        && !path.starts_with("output://")
                })
    })
}

/// Return the decoded size for an inline tool PDF with a canonical MIME,
/// header at offset zero and a complete end marker. This is a framing
/// check only. Do not open the file, interpret its contents or pass on
/// files that advertise encryption.
pub fn tool_pdf_size(media_type: &str, data: &str) -> Option<usize> {
    if media_type != PDF_MEDIA_TYPE || data.len() > MAX_TOOL_DOCUMENT_BYTES.div_ceil(3) * 4 {
        return None;
    }
    let bytes = decode_document(media_type, data).ok()?;
    tool_pdf_bytes_valid(&bytes).then_some(bytes.len())
}

/// Shared size and framing check before handing a tool result to a PDF
/// parser or model. This does not validate the page tree or any contents.
pub fn tool_pdf_bytes_valid(bytes: &[u8]) -> bool {
    let valid_version = bytes.starts_with(b"%PDF-2.0")
        || (bytes.starts_with(b"%PDF-1.") && matches!(bytes.get(7), Some(b'0'..=b'7')));
    bytes.len() <= MAX_TOOL_DOCUMENT_BYTES
        && valid_version
        && matches!(bytes.get(8), Some(b'\n' | b'\r'))
        && bytes.trim_ascii_end().ends_with(b"%%EOF")
        && !bytes.windows(8).any(|w| w == b"/Encrypt")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL_PDF: &[u8] = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\ntrailer\n<<>>\n%%EOF\n";

    #[test]
    fn tool_pdf_has_its_own_framing_and_size_limits() {
        let check = |bytes: &[u8]| tool_pdf_size(PDF_MEDIA_TYPE, &crate::encode_base64(bytes));
        assert_eq!(check(MINIMAL_PDF), Some(MINIMAL_PDF.len()));
        for bytes in [b"%PDF-1.0\r%%EOF".as_slice(), b"%PDF-2.0\r\n%%EOF\n"] {
            assert!(tool_pdf_bytes_valid(bytes));
            assert_eq!(check(bytes), Some(bytes.len()));
        }
        assert_eq!(tool_pdf_size("application/pdf", "!!"), None);
        assert_eq!(
            tool_pdf_size("Application/PDF", &crate::encode_base64(MINIMAL_PDF)),
            None
        );
        for invalid in [
            b"header%PDF-1.4\n%%EOF".as_slice(),
            b"%PDF-1.4\n%%EO",
            b"%PDF-1.4\n%%EOF extra",
            b"%PDF-1.A\n%%EOF",
            b"%PDF-1.8\n%%EOF",
            b"%PDF-2.1\n%%EOF",
            b"%PDF-1.70\n%%EOF",
            b"%PDF-1.7%%EOF",
            b"%PDF-1.4\n/Encrypt 2 0 R\n%%EOF",
        ] {
            assert_eq!(check(invalid), None);
        }
        let mut bytes = MINIMAL_PDF.to_vec();
        bytes.resize(MAX_TOOL_DOCUMENT_BYTES, b' ');
        assert_eq!(check(&bytes), Some(MAX_TOOL_DOCUMENT_BYTES));
        bytes.push(b' ');
        assert_eq!(check(&bytes), None);
        assert_eq!(
            validate_document_payload(PDF_MEDIA_TYPE, &crate::encode_base64(&bytes)),
            Ok(bytes.len())
        );
    }

    #[test]
    fn pdf_magic_accepts_versions_and_leading_junk_within_the_window() {
        assert!(is_pdf_bytes(MINIMAL_PDF));
        assert!(is_pdf_bytes(b"%PDF-1.7\n..."));
        assert!(is_pdf_bytes(b"%PDF-2.0\n..."));
        // The spec allows up to 1024 bytes of junk before the header.
        let mut offset = vec![b' '; 1000];
        offset.extend_from_slice(b"%PDF-1.5\n");
        assert!(is_pdf_bytes(&offset));
        // ...but not beyond it.
        let mut too_late = vec![b' '; PDF_MAGIC_WINDOW_BYTES];
        too_late.extend_from_slice(b"%PDF-1.5\n");
        assert!(!is_pdf_bytes(&too_late));
        // Only real PDF versions, not arbitrary suffixes.
        assert!(!is_pdf_bytes(b"%PDF-x.y\n"));
        assert!(!is_pdf_bytes(b"%PDF-3.0\n"));
        assert!(!is_pdf_bytes(b"hello world"));
        assert!(!is_pdf_bytes(b""));
        assert!(!is_pdf_bytes(b"%PDF-"));
    }

    #[test]
    fn names_are_basenames_bounded_controls_stripped_and_fall_back() {
        assert_eq!(sanitize_document_name(None), "document.pdf");
        assert_eq!(sanitize_document_name(Some("")), "document.pdf");
        assert_eq!(sanitize_document_name(Some("   ")), "document.pdf");
        assert_eq!(
            sanitize_document_name(Some("/tmp/a/b/report.pdf")),
            "report.pdf"
        );
        assert_eq!(
            sanitize_document_name(Some("C:\\Users\\me\\quarterly.pdf")),
            "quarterly.pdf"
        );
        assert_eq!(
            sanitize_document_name(Some("bad\u{0000}\nname.pdf")),
            "badname.pdf"
        );
        let long = format!("{}.pdf", "x".repeat(400));
        assert_eq!(
            sanitize_document_name(Some(&long)).chars().count(),
            MAX_DOCUMENT_NAME_CHARS
        );
        assert_eq!(sanitize_document_name(Some("dir/")), "document.pdf");
    }

    #[test]
    fn payload_validation_enforces_type_base64_magic_and_size() {
        let pdf = crate::image::encode_base64(MINIMAL_PDF);
        assert_eq!(
            validate_document_payload("application/pdf", &pdf).expect("valid pdf"),
            MINIMAL_PDF.len()
        );
        assert_eq!(
            validate_document_payload(" APPLICATION/PDF ", &pdf).expect("mime is trimmed"),
            MINIMAL_PDF.len()
        );
        assert_eq!(
            validate_document_payload("text/plain", &pdf).unwrap_err(),
            DocumentError::UnsupportedMediaType
        );
        assert_eq!(
            validate_document_payload("application/pdf", "").unwrap_err(),
            DocumentError::Empty
        );
        assert_eq!(
            validate_document_payload("application/pdf", "   ").unwrap_err(),
            DocumentError::Empty
        );
        assert_eq!(
            validate_document_payload("application/pdf", "not-base64!!").unwrap_err(),
            DocumentError::InvalidBase64
        );
        // Unpadded / whitespace-laden base64 is rejected strictly.
        assert_eq!(
            validate_document_payload("application/pdf", "JVBERi0xLjQ").unwrap_err(),
            DocumentError::InvalidBase64
        );
        let not_pdf = crate::image::encode_base64(b"this is plain text, not a pdf");
        assert_eq!(
            validate_document_payload("application/pdf", &not_pdf).unwrap_err(),
            DocumentError::InvalidMagic
        );
        // A PNG declared as a PDF is rejected by the magic check.
        let png = crate::image::encode_base64(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        assert_eq!(
            validate_document_payload("application/pdf", &png).unwrap_err(),
            DocumentError::InvalidMagic
        );

        // Oversized payload: rejected before decoding by base64 length...
        let huge = "A".repeat(MAX_ENCODED_DOCUMENT_LEN + 4);
        assert_eq!(
            validate_document_payload("application/pdf", &huge).unwrap_err(),
            DocumentError::TooLarge
        );
        // ...and after decoding by raw byte count (16 MiB + 1 byte).
        let mut oversized = MINIMAL_PDF.to_vec();
        oversized.resize(MAX_DOCUMENT_BYTES + 1, 0);
        let encoded = crate::image::encode_base64(&oversized);
        assert_eq!(
            validate_document_payload("application/pdf", &encoded).unwrap_err(),
            DocumentError::TooLarge
        );
        // Exactly 16 MiB is accepted.
        let mut max = MINIMAL_PDF.to_vec();
        max.resize(MAX_DOCUMENT_BYTES, 0);
        assert_eq!(
            validate_document_payload("application/pdf", &crate::image::encode_base64(&max))
                .expect("exact cap"),
            MAX_DOCUMENT_BYTES
        );
    }

    #[test]
    fn combined_caps_are_consistent_with_the_export_budget() {
        assert_eq!(MAX_MESSAGE_ATTACHMENTS, 8);
        assert_eq!(MAX_MESSAGE_IMAGES, 4);
        assert_eq!(MAX_MESSAGE_IMAGE_BYTES, 8 * 1024 * 1024);
        assert_eq!(MAX_MESSAGE_TOTAL_IMAGE_BYTES, 16 * 1024 * 1024);
        assert_eq!(MAX_DOCUMENT_BYTES, 16 * 1024 * 1024);
        assert_eq!(MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES, 20 * 1024 * 1024);
        // Worst-case valid message fits the 32 MiB export/import cap.
        let worst_case_base64 = MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES.div_ceil(3) * 4;
        assert!(worst_case_base64 < 32 * 1024 * 1024);
    }
}
