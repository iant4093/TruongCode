//! Explicit local text context for a headless prompt.
use std::path::PathBuf;

use super::{attachments, CliError};
use crate::local_context::{LocalContext, MAX_CONTEXT_BYTES};
use opencode_core::document::MAX_MESSAGE_ATTACHMENTS;

pub(super) fn append(
    prefix: Option<String>,
    context_files: &[PathBuf],
    files: &[PathBuf],
    references: &[String],
) -> Result<(String, usize), CliError> {
    if context_files.len() + files.len() + references.len() > MAX_MESSAGE_ATTACHMENTS {
        return Err(CliError::Message(format!(
            "Attach at most {MAX_MESSAGE_ATTACHMENTS} files across --context-file, --reference and --file."
        )));
    }
    let mut prompt = prefix.unwrap_or_default();
    let mut remaining = MAX_CONTEXT_BYTES;
    // --context-file always precedes text inferred from --file, and
    // each flag has its own numbering. Count media before filtering it.
    for (paths, explicit) in [(context_files, true), (files, false)] {
        for (index, path) in paths.iter().enumerate() {
            if !explicit && attachments::media_type(path).is_some() {
                continue;
            }
            let context = LocalContext::read_for_cli(path, explicit, remaining).map_err(|error| {
                let position = index + 1;
                let reason = attachments::read_reason(error);
                if explicit {
                    CliError::Message(format!(
                        "cannot read --context-file #{position} ({reason}). Use a regular UTF-8 text file."
                    ))
                } else {
                    CliError::Message(format!(
                        "cannot attach --file #{position} ({reason}). The CLI expected a PNG, JPEG, \
                         WebP, GIF, PDF, supported audio or video file, a folder or text saved as UTF-8."
                    ))
                }
            })?;
            remaining -= context.text().len();
            context.append_to(&mut prompt);
        }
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
