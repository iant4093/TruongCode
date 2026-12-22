//! Explicit local text context for a headless prompt.
use std::path::PathBuf;

use super::CliError;
use crate::local_context::{LocalContext, MAX_CONTEXT_BYTES};
use opencode_core::document::MAX_MESSAGE_ATTACHMENTS;

pub(super) fn append(
    prefix: Option<String>,
    files: &[PathBuf],
    explicit_text_count: usize,
    media_count: usize,
) -> Result<(String, usize), CliError> {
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
        let explicit = index < explicit_text_count;
        let context = LocalContext::read_for_cli(path, explicit, remaining)
            .map_err(|error| invalid(&error.to_string()))?;
        remaining -= context.text().len();
        context.append_to(&mut prompt);
    }
    Ok((prompt, MAX_CONTEXT_BYTES - remaining))
}
