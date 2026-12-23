//! Native safeguards shared by terminal and desktop side questions.

use super::{excerpt_host, EnvSecretStore, Runtime};
use crate::{
    runtime::aside::{PrivateText, MAX_BODY},
    tui::{
        aside::{printable, MAX_QUESTION},
        editor,
        export::protected_fragments,
    },
};

const MAX_CONTEXT: usize = 6;
pub(super) const PRIVATE: &str =
    "This text could not be shared safely. Check for protected values or terminal controls.";

fn quote(text: &str) -> Result<PrivateText, &'static str> {
    serde_json::to_string(text)
        .map(PrivateText::new)
        .map_err(|_| PRIVATE)
}

/// Opaque snapshot of configured credentials and saved shell secrets.
/// Recheck with a fresh snapshot before sending or displaying a reply.
#[derive(PartialEq, Eq)]
pub struct Guard(editor::ProtectedValues);

impl Guard {
    /// Fail closed if private values cannot be read for this workspace.
    pub fn new(runtime: &Runtime, store: &EnvSecretStore) -> Result<Self, &'static str> {
        excerpt_host::reference_protection(runtime, store)
            .map(Self)
            .map_err(|_| PRIVATE)
    }

    pub(crate) fn snapshot(
        config: &opencode_integrations::config::LoadedConfig,
        workspace: &std::path::Path,
        store: &EnvSecretStore,
    ) -> Result<Self, &'static str> {
        let stored = store.redaction_values(workspace).map_err(|_| PRIVATE)?;
        editor::protected_values(config, stored)
            .map(Self)
            .map_err(|_| PRIVATE)
    }

    /// Text selected automatically deserves the stricter excerpt policy.
    pub(crate) fn automatic(&self, text: &str) -> bool {
        self.safe(text) && !text.lines().any(editor::sensitive_line)
    }

    /// Explicit questions and answers may discuss credentials, but must
    /// contain neither protected values nor terminal or bidi controls.
    pub fn safe(&self, text: &str) -> bool {
        printable(text) && !self.0.contains_diff_value(text)
    }

    /// Validate a user-selected source file before line numbering or
    /// extraction can separate parts of a protected value. Keep CRLF in
    /// the original attachment. Lone carriage returns are not source text.
    pub fn allows_attachment(&self, text: &str) -> bool {
        let clean = if text.contains('\r') {
            std::borrow::Cow::Owned(text.replace("\r\n", "\n"))
        } else {
            std::borrow::Cow::Borrowed(text)
        };
        self.safe(&clean) && self.0.output_redactor().redact(text) == text
    }

    /// Prepare the exact reviewed message. Only pass visible user and
    /// assistant text, newest first, stopping at a compaction boundary.
    /// Hosts filter out generated attachment labels and private activity.
    pub fn body<'r, 'a>(
        &self,
        question: &str,
        context_newest_first: impl IntoIterator<Item = (&'r str, &'a str)>,
        budget: usize,
    ) -> Result<(PrivateText, usize), &'static str> {
        self.compose(question, context_newest_first, budget, budget)
    }

    /// Prepare the exact body and maximum reply together, for both hosts.
    /// The question can claim space from the reply. Optional excerpts cannot.
    pub fn review<'r, 'a>(
        &self,
        model: &opencode_core::ModelSpec,
        question: &str,
        context_newest_first: impl IntoIterator<Item = (&'r str, &'a str)>,
    ) -> Result<(PrivateText, usize, u32), &'static str> {
        let (normal, _) = crate::runtime::aside::limits(model);
        let (body, count) = self.compose(question, context_newest_first, MAX_BODY, normal)?;
        let output = crate::runtime::aside::fitted_output(model, &body)?;
        Ok((body, count, output))
    }

    fn compose<'r, 'a>(
        &self,
        question: &str,
        context_newest_first: impl IntoIterator<Item = (&'r str, &'a str)>,
        question_limit: usize,
        excerpt_limit: usize,
    ) -> Result<(PrivateText, usize), &'static str> {
        let budget = question_limit.min(MAX_BODY);
        if question.trim().is_empty() || question.len() > MAX_QUESTION || !self.safe(question) {
            return Err(PRIVATE);
        }
        let mut text = PrivateText::new(String::from("Side question: "));
        text.push_str(&quote(question)?);
        if text.len() > budget {
            return Err("This question is too long for the active model.");
        }
        let mut remaining = budget.min(excerpt_limit).saturating_sub(text.len() + 64);
        let mut context = Vec::new();
        for (role, value) in context_newest_first.into_iter().take(128) {
            if context.len() == MAX_CONTEXT {
                break;
            }
            if !matches!(role, "user" | "assistant") {
                continue;
            }
            if value.is_empty()
                || value.len() > remaining
                || !self.safe(value)
                || value.lines().any(editor::sensitive_line)
            {
                continue;
            }
            let quoted = quote(value)?;
            let size = quoted.len() + role.len() + 3;
            if size > remaining {
                break;
            }
            remaining -= size;
            context.push((role, quoted, value));
        }
        if !context.is_empty() {
            // The review prints the question first. In chat order it follows
            // the latest excerpt. Check both boundaries without the quotes.
            let parts = context.iter().rev().map(|(_, _, value)| *value);
            if protected_fragments(&self.0, std::iter::once(question).chain(parts.clone()))
                || protected_fragments(&self.0, parts.chain(std::iter::once(question)))
            {
                return Err(PRIVATE);
            }
            text.push_str("\n\nVisible chat excerpts, oldest first:");
            for (role, excerpt, _) in context.iter().rev() {
                text.push('\n');
                text.push_str(role);
                text.push_str(": ");
                text.push_str(excerpt);
            }
        }
        if !self.safe(&text) {
            return Err(PRIVATE);
        }
        Ok((text, context.len()))
    }
}
