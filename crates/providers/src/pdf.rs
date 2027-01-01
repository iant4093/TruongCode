//! Defense for replayed user attachments. A partial download must not
//! poison every future turn even after the local file is replaced.

use opencode_core::{
    decode_base64,
    document::{
        is_pdf_bytes, MAX_DOCUMENT_BYTES, MAX_ENCODED_DOCUMENT_LEN, PDF_MAGIC_WINDOW_BYTES,
        PDF_MEDIA_TYPE,
    },
    Message, MessagePart, Role,
};

const INCOMPLETE: &str = "[PDF omitted: missing or incomplete PDF header or end marker. Ask the user for a complete copy.]";

fn complete(data: &str) -> bool {
    if data.len() > MAX_ENCODED_DOCUMENT_LEN {
        return false;
    }
    // Validate one bounded attachment at a time. Older histories may also
    // contain a broken base64 quartet, including in the middle of the file.
    let Ok(bytes) = decode_base64(data) else {
        return false;
    };
    let tail = &bytes[bytes.len().saturating_sub(PDF_MAGIC_WINDOW_BYTES)..];
    bytes.len() <= MAX_DOCUMENT_BYTES
        && is_pdf_bytes(&bytes)
        && tail.windows(5).any(|marker| marker == b"%%EOF")
}

/// Replace only the offending part, retaining cache positions and adjacent
/// media. Tool documents have their own, stricter provenance and size checks.
pub(crate) fn project(messages: &mut [Message]) {
    for message in messages.iter_mut().filter(|row| row.role == Role::User) {
        for part in &mut message.parts {
            if let MessagePart::Document {
                media_type, data, ..
            } = part
            {
                if media_type == PDF_MEDIA_TYPE && !complete(data) {
                    *part = MessagePart::text(INCOMPLETE);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::encode_base64;
    use uuid::Uuid;

    #[test]
    fn both_pdf_markers_must_be_in_their_own_kibibyte_window() {
        let mut document = vec![b' '; PDF_MAGIC_WINDOW_BYTES - 7];
        document.extend_from_slice(b"%PDF-1.7\n%%EOF");
        document.resize(document.len() + PDF_MAGIC_WINDOW_BYTES - 5, b'\n');
        assert!(complete(&encode_base64(&document)));
        document.push(b'\n');
        assert!(!complete(&encode_base64(&document)));
        document.pop();
        document.insert(0, b' ');
        assert!(!complete(&encode_base64(&document)));
        for bytes in [b"%PDF-2.0\n%%EO".as_slice(), b"not a pdf\n%%EOF", b""] {
            assert!(!complete(&encode_base64(bytes)));
        }
        assert!(!complete("%%%%"));
        assert!(!complete(&"A".repeat(MAX_ENCODED_DOCUMENT_LEN + 1)));
    }

    #[test]
    fn only_damaged_user_documents_change_on_repeated_projections() {
        let mut row = Message::text(Uuid::nil(), Role::User, "Read these.", 1);
        let valid = encode_base64(b"%PDF-2.0\r\nexample\n%%EOF\n");
        row.parts
            .push(MessagePart::document(PDF_MEDIA_TYPE, &valid, None));
        row.parts.push(MessagePart::document(
            PDF_MEDIA_TYPE,
            encode_base64(b"%PDF-1.7\nprivate"),
            Some("sensitive.pdf".into()),
        ));
        row.parts.push(MessagePart::text("Keep this too."));
        let mut other = row.clone();
        other.role = Role::Assistant;
        let mut messages = vec![row.clone(), other.clone()];
        project(&mut messages);
        let mut expected = row;
        expected.parts[2] = MessagePart::text(INCOMPLETE);
        assert_eq!(messages[0], expected);
        assert_eq!(messages[1], other);
        project(&mut messages);
        assert_eq!(messages[0], expected);
    }
}
