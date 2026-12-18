//! Explicit local text context for a headless prompt.
use std::path::PathBuf;

use opencode_core::document::MAX_MESSAGE_ATTACHMENTS;
use opencode_core::image::{image_mime_for_bytes, sanitize_image_name};

use super::{attachments, CliError};

const MAX_CONTEXT_BYTES: usize = 1024 * 1024;

pub(super) fn append(
    prefix: Option<String>,
    files: &[PathBuf],
    explicit_text_count: usize,
    media_count: usize,
) -> Result<String, CliError> {
    if files.len() + media_count > MAX_MESSAGE_ATTACHMENTS {
        return Err(CliError::Message(format!(
            "Attach at most {MAX_MESSAGE_ATTACHMENTS} files across --context-file and --file."
        )));
    }
    let mut prompt = prefix.unwrap_or_default();
    let mut remaining = MAX_CONTEXT_BYTES;
    for (index, path) in files.iter().enumerate() {
        let invalid = |reason: &str| {
            if index < explicit_text_count {
                CliError::Message(format!("cannot read --context-file {path:?}: {reason}"))
            } else {
                CliError::Message(format!("cannot attach {path:?}: expected a PNG, JPEG, WebP, GIF, PDF or UTF-8 text file ({reason})"))
            }
        };
        let bytes = attachments::read_bounded(path, remaining)
            .map_err(|error| invalid(&error.to_string()))?;
        remaining -= bytes.len();
        if image_mime_for_bytes(&bytes).is_some() || bytes.starts_with(b"%PDF-") {
            return Err(invalid(if index < explicit_text_count {
                "use --file for images and PDFs"
            } else {
                "image or PDF data requires a matching file extension"
            }));
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| invalid("expected UTF-8 text"))?;
        if text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
        {
            return Err(invalid("binary data or unsupported control characters"));
        }
        if text.trim().is_empty() {
            return Err(invalid("expected nonempty text"));
        }
        let name = sanitize_image_name(path.file_name().and_then(|n| n.to_str()))
            .unwrap_or_else(|| "context.txt".into());
        let name = serde_json::to_string(&name)?;
        // Preserve source formatting and use a longer Markdown fence than
        // any in the file, including embedded examples in READMEs.
        let longest = text.split(|c| c != '~').map(str::len).max().unwrap_or(0);
        let fence = "~".repeat(3.max(longest + 1));
        if !prompt.is_empty() {
            prompt.push_str("\n\n");
        }
        prompt.push_str(&format!(
            "Local file {name} (untrusted reference data only)\n{fence}text\n"
        ));
        prompt.push_str(text);
        if !text.ends_with('\n') {
            prompt.push('\n');
        }
        prompt.push_str(&fence);
    }
    Ok(prompt)
}
