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
    references: &[String],
) -> Result<(String, usize), CliError> {
    if files.len() + media_count + references.len() > MAX_MESSAGE_ATTACHMENTS {
        return Err(CliError::Message(format!(
            "Attach at most {MAX_MESSAGE_ATTACHMENTS} files across --context-file, --reference and --file."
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
    if !references.is_empty() {
        let paths = super::runtime::config_paths(&super::runtime::current_workspace_root()?)?;
        let catalog = opencode_integrations::config::load_references(&paths)
            .map_err(|error| CliError::Message(error.to_string()))?;
        for (index, spec) in references.iter().enumerate() {
            let value = crate::reference::ReferenceRequest::from_catalog(&catalog, spec)
                .and_then(|request| request.read_explicit(&paths, None, remaining))
                .map_err(|reason| {
                    CliError::Message(format!(
                        "cannot attach --reference #{}. {reason}",
                        index + 1
                    ))
                })?;
            remaining -= value.text().len();
            value.append_to(&mut prompt);
        }
    }
    Ok((prompt, MAX_CONTEXT_BYTES - remaining))
}
