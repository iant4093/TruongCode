//! TUI-only staging commands. Local paths do not enter prompt history.
use super::state::{AppState, Effect, NoticeKind, Overlay, TranscriptEntry};
use opencode_core::agent::UserAttachment;

use super::completions::{BuiltinCommand, SlashCommandKind};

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

    /// An exact Enter is the only slash action that may read the clipboard.
    /// Plain completion, bracketed paste and repeats cannot opt in.
    pub(super) fn typed_paste_image(&mut self, press: bool) -> Option<Vec<Effect>> {
        if self.composer.chars().iter().find(|ch| !ch.is_whitespace()) != Some(&'/') {
            return None;
        }
        match &self.overlay {
            Overlay::None => {}
            Overlay::Slash {
                selected, matches, ..
            } if matches
                .get(*selected)
                .and_then(|index| self.commands.get(*index))
                .is_some_and(|entry| {
                    entry.kind == SlashCommandKind::Builtin(BuiltinCommand::PasteImage)
                }) => {}
            _ => return None,
        }
        let text = self.composer.text();
        let mut words = text.split_whitespace();
        if words.next() != Some("/paste-image") {
            return None;
        }
        if !press {
            return Some(Vec::new());
        }
        if words.next().is_some() || text.contains(['\n', '\r']) {
            self.push_notice(
                NoticeKind::Warning,
                "Use /paste-image alone or Ctrl+X Y in a draft.",
            );
            return Some(Vec::new());
        }
        self.close_overlay();
        Some(self.request_paste_image(true))
    }

    pub(super) fn request_paste_image(&mut self, slash: bool) -> Vec<Effect> {
        self.suppress_repeat = true;
        if !self.overlay.is_none() || !self.prompt_available() || self.composer.rejected_setup {
            return Vec::new();
        }
        if self.worker_parent.is_some() {
            self.worker_notice();
            return Vec::new();
        }
        if self.busy || self.composer.has_recall_draft() {
            self.push_notice(
                NoticeKind::Warning,
                "Finish the active turn or history edit before pasting an image.",
            );
            return Vec::new();
        }
        let Some(session) = self.session_id else {
            self.push_notice(
                NoticeKind::Warning,
                "Start a session before pasting an image.",
            );
            return Vec::new();
        };
        vec![Effect::PasteImage { session, slash }]
    }

    /// The worker emits PNG. Reserve only what the current message and
    /// effective agent model can still carry (four base64 bytes per triple).
    pub(super) fn clipboard_image_limit(&self) -> Result<usize, &'static str> {
        let mut limit = self.pending_files.clipboard_image_limit()?;
        let model = self
            .catalog_models
            .iter()
            .find(|model| model.id == self.displayed_model())
            .ok_or("Choose a known model before pasting an image.")?;
        if opencode_core::agent::validate_model_attachments(model, self.pending_files.iter())
            .is_err()
        {
            return Err("Review the staged files or switch models before pasting an image.");
        }
        if let Some(media) = &model.input_media {
            if !media.permits_image("image/png") {
                return Err("This model cannot accept PNG images. Switch models before pasting.");
            }
            let mut count = 0;
            let mut encoded = 0;
            for file in self.pending_files.iter() {
                if let UserAttachment::Image(image) = file {
                    count += 1;
                    encoded += image.data.len();
                }
            }
            if media.max_images.is_some_and(|max| count >= max.get()) {
                return Err("Image limit reached for this model. Use /detach or switch models.");
            }
            if let Some(max) = media.max_encoded_image_bytes {
                limit = limit.min(max.get().saturating_sub(encoded) / 4 * 3);
            }
        }
        // A PNG needs a signature plus IHDR, IDAT and IEND chunks at minimum.
        if limit < 57 {
            return Err("Not enough image space. Use /detach or switch models.");
        }
        Ok(limit)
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
