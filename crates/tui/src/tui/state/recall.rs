//! An in-memory list of confirmed drafts for the owning chat. Persisted
//! user-role rows can also be steers, worker results and expanded commands.
//! They must never become editable merely because they appear in a transcript.
use std::fmt;

use super::{marks::Marks, AppState, Composer, NoticeKind, QueueOrigin, Submission};
use crate::tui::{credentials, editor::ProtectedValues, fork_picker::unsafe_character};

const MAX_ENTRIES: usize = 50;
const MAX_ENTRY_BYTES: usize = 64 * 1024;
const MAX_TOTAL_BYTES: usize = 1024 * 1024;

#[derive(Clone, Default)]
pub(super) struct Prompts {
    text: Vec<String>,
    // An entry is eligible for keyboard recall only when it was sent from
    // this chat's interactive composer. Keep its original presentation marks.
    local: Vec<Option<Marks>>,
    discarded: usize,
    bytes: usize,
}

impl fmt::Debug for Prompts {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Prompts")
            .field("count", &self.text.len())
            .finish_non_exhaustive()
    }
}

impl Prompts {
    fn push(&mut self, prompt: &str, marks: Option<Marks>) {
        if prompt.len() > MAX_ENTRY_BYTES
            || prompt.trim().is_empty()
            || prompt.split('\n').count() > 1000
            || credentials::reserved(prompt)
        {
            return;
        }
        if self.text.last().is_some_and(|last| last == prompt) {
            if let Some(previous) = self.local.last_mut() {
                *previous = marks;
            }
            return;
        }
        self.bytes += prompt.len();
        self.text.push(prompt.to_owned());
        self.local.push(marks);
        while self.text.len() > MAX_ENTRIES || self.bytes > MAX_TOTAL_BYTES {
            self.bytes -= self.text.remove(0).len();
            self.local.remove(0);
            // A queued turn can finish while the user is browsing. Absolute
            // positions keep evictions from skipping or repeating a prompt.
            self.discarded += 1;
        }
    }
}

impl Composer {
    pub(in crate::tui) fn set_external_prompt(&mut self, prompt: &str) {
        self.set_text(prompt);
        self.edit.external_input = true;
    }

    pub(in crate::tui) fn inherit_prompt(&mut self, prompt: &str) {
        self.history.push(prompt, None);
    }

    #[cfg(test)]
    pub(in crate::tui) fn record_prompt(&mut self, prompt: &str) {
        self.history.push(prompt, Some(Marks::default()));
    }

    pub(super) fn record_submission(&mut self, prompt: String) -> Submission {
        let mut marks = std::mem::take(&mut self.marks);
        if !marks.has_paste() {
            let start = self
                .chars
                .iter()
                .take_while(|ch| ch.is_whitespace())
                .count();
            let end = start + prompt.chars().count();
            marks.edit(end..self.chars.len(), 0);
            marks.edit(0..start, 0);
        }
        self.record_marked(prompt, marks, !self.edit.external_input)
    }

    pub(in crate::tui) fn record_queued(
        &mut self,
        prompt: String,
        origin: QueueOrigin,
    ) -> Submission {
        self.record_marked(prompt, origin.into_marks(), true)
    }

    fn record_marked(&mut self, text: String, marks: Marks, local: bool) -> Submission {
        let occupied = marks.occupied(&text);
        self.history.push(&text, local.then_some(marks));
        Submission { text, occupied }
    }

    fn move_history(&mut self, next: bool, accept: impl Fn(&str, bool) -> bool) -> bool {
        if next && self.history_pos.is_none() {
            return false;
        }
        let mut choices = self
            .history
            .text
            .iter()
            .enumerate()
            .filter(|(index, prompt)| {
                let position = self.history.discarded + index;
                self.history_pos
                    .is_none_or(|at| if next { position > at } else { position < at })
                    && accept(prompt, self.history.local[*index].is_some())
            });
        let target = if next {
            choices.next()
        } else {
            choices.next_back()
        };
        if let Some((index, prompt)) = target {
            if self.history_pos.is_none() {
                self.draft = self.text();
                self.draft_marks = std::mem::take(&mut self.marks);
                self.draft_edit = Some(Box::new((std::mem::take(&mut self.edit), self.cursor)));
            }
            self.history_pos = Some(self.history.discarded + index);
            self.edit = Default::default();
            self.marks = self.history.local[index].clone().unwrap_or_default();
            self.chars = prompt.chars().collect();
            self.cursor = self.chars.len();
            return true;
        }
        if !next {
            return false;
        }
        self.history_pos = None;
        self.chars = self.draft.chars().collect();
        self.draft.clear();
        self.marks = std::mem::take(&mut self.draft_marks);
        if let Some(saved) = self.draft_edit.take() {
            (self.edit, self.cursor) = *saved;
        } else {
            self.edit = Default::default();
            self.cursor = self.chars.len();
        }
        true
    }

    /// Previous programmatic history entry, preserving the in-progress draft.
    pub fn history_prev(&mut self) -> bool {
        self.move_history(false, |_, _| true)
    }

    /// Next programmatic entry, or restore the saved draft at the newest.
    pub fn history_next(&mut self) -> bool {
        self.move_history(true, |_, _| true)
    }

    /// Prompt history (oldest first).
    pub fn history(&self) -> &[String] {
        &self.history.text
    }
}

impl AppState {
    pub(in crate::tui) fn recall_prompt(
        &mut self,
        next: bool,
        protect: impl FnOnce() -> Result<ProtectedValues, &'static str>,
    ) {
        if self.worker_parent.is_some()
            || !self.prompt_available()
            || !self.overlay.is_none()
            || self.composer.history().is_empty()
            || (next && self.composer.history_pos.is_none())
        {
            return;
        }
        let protected = match protect() {
            Ok(value) => value,
            Err(message) => {
                self.push_notice(NoticeKind::Warning, message);
                return;
            }
        };
        let redactor = protected.output_redactor();
        let changed = self.composer.move_history(next, |text, local| {
            local
                && !text.trim_start().starts_with(['/', '!'])
                && !text.chars().any(unsafe_character)
                && !opencode_core::agent::contains_background_result(text)
                && !text.lines().any(credentials::reserved)
                && !protected.contains(text)
                && (!redactor.is_active() || redactor.redact(text) == text)
        });
        if changed {
            // A recalled @reference is literal text. Never arm completion,
            // a hidden review, an automatic file read or a slash command.
            self.file_menu.reset();
            self.close_overlay();
            // Up may have just replaced a different draft. Down can restore
            // that draft, including staged files. Drain buffered submission
            // shortcuts until the new selection has reached the terminal.
            self.picker_barrier |= !self.composer.is_empty() || self.has_files();
        }
    }
}

#[cfg(test)]
mod tests;
