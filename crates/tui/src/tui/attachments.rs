//! TUI-only staging commands. Local paths do not enter prompt history.
use super::state::{AppState, Effect, NoticeKind, Overlay, TranscriptEntry};
use opencode_core::agent::UserAttachment;

impl AppState {
    pub(super) fn has_files(&self) -> bool {
        self.pending_files.iter().len() != 0
    }

    pub(super) fn file_labels(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.pending_files.iter().map(|file| match file {
            UserAttachment::Image(image) => ("image", image.name.as_deref().unwrap_or("image")),
            UserAttachment::Document(pdf) => ("PDF", pdf.name.as_deref().unwrap_or("document.pdf")),
        })
    }

    /// Check the active agent's effective model before taking any text or
    /// showing optimistic transcript entries. Staged bytes survive a switch.
    pub(super) fn files_compatible(&mut self) -> bool {
        if !self.has_files() {
            return true;
        }
        let Some(model) = self
            .catalog_models
            .iter()
            .find(|model| model.id == self.displayed_model())
        else {
            return true;
        };
        if let Err(error) =
            opencode_core::agent::validate_model_attachments(model, self.pending_files.iter())
        {
            self.push_notice(NoticeKind::Warning, error.to_string());
            return false;
        }
        true
    }

    pub(super) fn note_staged_files(&mut self) {
        if !self.files_compatible() {
            return;
        }
        let parsing = self
            .catalog_models
            .iter()
            .find(|model| model.id == self.displayed_model())
            .and_then(|model| model.input_media.as_ref())
            .and_then(|rules| rules.pdf);
        if parsing == Some(opencode_core::PdfInput::Gateway)
            && self
                .pending_files
                .iter()
                .any(|file| matches!(file, UserAttachment::Document(_)))
        {
            self.push_notice(NoticeKind::Warning,
                "The gateway may charge for PDF parsing on each request. Use /detach to remove the file before sending.");
        }
    }

    pub(super) fn warn_files_with_command(&mut self) {
        self.push_notice(NoticeKind::Warning,"Send the staged files in a regular prompt or use /detach all before running a custom command.");
    }

    pub(super) fn submit_file_command(&mut self) -> Option<Vec<Effect>> {
        let draft = self.composer.text();
        let trimmed = draft.trim();
        let (cmd, value) = trimmed
            .split_once(char::is_whitespace)
            .unwrap_or((trimmed, ""));
        if !matches!(cmd, "/attach" | "/detach") {
            return None;
        }
        let value = value.trim();
        let mut effects = Vec::new();
        if self.busy {
            self.push_notice(
                NoticeKind::Warning,
                "Wait for the turn to finish before changing attachments.",
            );
        } else if cmd == "/attach" {
            let path = match value.chars().next() {
                Some(quote @ ('"' | '\'')) => value[1..].strip_suffix(quote).unwrap_or(""),
                _ => value,
            };
            if path.is_empty() || path.contains(char::is_control) {
                self.push_notice(
                    NoticeKind::Warning,
                    "Use /attach followed by one image or PDF path.",
                );
            } else if let Some(session) = self.session_id {
                effects.push(Effect::AttachFile {
                    session,
                    path: self.workspace_root.join(path),
                });
            } else {
                self.push_notice(
                    NoticeKind::Warning,
                    "Start a session before attaching files.",
                );
            }
        } else if value == "all" {
            self.pending_files = Default::default();
            self.composer.clear();
        } else if value
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .is_some_and(|n| self.pending_files.remove(n))
        {
            self.composer.clear();
        } else {
            self.push_notice(
                NoticeKind::Warning,
                "Use /detach with a staged file number or /detach all.",
            );
        }
        self.overlay = Overlay::None;
        Some(effects)
    }

    pub(super) fn show_staged_files(&mut self) {
        for (offset, file) in self.pending_files.iter().enumerate() {
            self.media_history
                .record_file(self.transcript.len() + offset, file);
        }
        let labels: Vec<_> = self
            .file_labels()
            .map(|(kind, name)| TranscriptEntry::User {
                text: format!("[{kind}: {name}]"),
            })
            .collect();
        self.transcript.extend(labels);
    }
}
