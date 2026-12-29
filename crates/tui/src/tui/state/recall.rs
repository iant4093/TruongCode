//! An in-memory list of confirmed drafts for the owning chat. Persisted
//! user-role rows can also be steers, worker results and expanded commands.
//! They must never become editable merely because they appear in a transcript.
use std::{
    fmt,
    sync::{Arc, Weak},
};

use super::{edit::Editor, marks::Marks, AppState, Composer, NoticeKind, QueueOrigin, Submission};
use crate::tui::{credentials, editor::ProtectedValues, fork_picker::unsafe_character};

const MAX_ENTRIES: usize = 50;
const MAX_ENTRY_BYTES: usize = 64 * 1024;
const MAX_TOTAL_BYTES: usize = 1024 * 1024;

#[derive(Clone, Default)]
pub(super) struct Prompts {
    text: Vec<String>,
    // An entry is eligible for keyboard recall only when it was sent from
    // this chat's interactive composer. Keep its original presentation marks.
    local: Vec<Option<Arc<Marks>>>,
    discarded: usize,
    bytes: usize,
}

// One parked editor, never another Composer or a chain of parked drafts.
// A duplicate submission replaces the local marks even if the text and
// absolute position are identical. The weak token follows that distinction
// without pinning the marks or a removed history row.
#[derive(Clone)]
pub(super) struct Parked {
    chars: Vec<char>,
    marks: Marks,
    edit: Editor,
    cursor: usize,
    source: Option<(usize, Weak<Marks>)>,
}

impl Parked {
    pub(super) fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }
}

impl fmt::Debug for Parked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Parked").finish_non_exhaustive()
    }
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
        let marks = marks.map(Arc::new);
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

    /// Called only after undoing the original edit of this recall. Text
    /// equality alone must not reattach a newly typed or replaced prompt.
    pub(super) fn resume_recall(&mut self) {
        let Some(parked) = &self.parked else { return };
        self.history_pos = parked.source.as_ref().and_then(|(position, origin)| {
            let index = position.checked_sub(self.history.discarded)?;
            let marks = self.history.local.get(index)?.as_ref()?;
            (Arc::ptr_eq(marks, &origin.upgrade()?)
                && self
                    .chars
                    .iter()
                    .copied()
                    .eq(self.history.text.get(index)?.chars()))
            .then_some(*position)
        });
        if self.history_pos.is_none() {
            self.parked = None;
        }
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
                self.parked = Some(Box::new(Parked {
                    chars: std::mem::take(&mut self.chars),
                    marks: std::mem::take(&mut self.marks),
                    edit: std::mem::take(&mut self.edit),
                    cursor: self.cursor,
                    source: None,
                }));
            }
            let position = self.history.discarded + index;
            let origin = self.history.local[index].as_ref();
            if let Some(draft) = &mut self.parked {
                draft.source = origin.map(|marks| (position, Arc::downgrade(marks)));
            }
            self.history_pos = Some(position);
            self.edit = Default::default();
            self.marks = origin.map(|marks| Marks::clone(marks)).unwrap_or_default();
            self.marks.invalidate_projection();
            self.chars = prompt.chars().collect();
            self.cursor = self.chars.len();
            return true;
        }
        if !next {
            return false;
        }
        let Some(saved) = self.parked.take() else {
            return false;
        };
        self.history_pos = None;
        self.chars = saved.chars;
        self.marks = saved.marks;
        self.marks.invalidate_projection();
        self.edit = saved.edit;
        self.cursor = saved.cursor;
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
    /// Handle visual movement before consulting protected prompt history.
    pub(in crate::tui) fn move_prompt_row(&mut self, next: bool, land_on_end: bool) -> bool {
        if self.composer.is_empty()
            || !(self.vertical(next, false) || next && land_on_end && self.move_to_draft_edge(true))
        {
            return false;
        }
        self.refresh_completion_overlay();
        true
    }

    pub(in crate::tui) fn recall_prompt(
        &mut self,
        next: bool,
        fallback_start: bool,
        protect: impl FnOnce() -> Result<ProtectedValues, &'static str>,
    ) {
        if self.worker_parent.is_some()
            || !self.prompt_available()
            || !self.overlay.is_none()
            || (next && self.composer.history_pos.is_none())
        {
            return;
        }
        let changed = if self.composer.history().is_empty() {
            false
        } else {
            let protected = match protect() {
                Ok(value) => value,
                Err(message) => {
                    self.push_notice(NoticeKind::Warning, message);
                    return;
                }
            };
            let redactor = protected.output_redactor();
            self.composer.move_history(next, |text, local| {
                local
                    && !text.trim_start().starts_with(['/', '!'])
                    && !text.chars().any(unsafe_character)
                    && !opencode_core::agent::contains_background_result(text)
                    && !text.lines().any(credentials::reserved)
                    && !protected.contains(text)
                    && (!redactor.is_active() || redactor.redact(text) == text)
            })
        };
        if changed {
            // A recalled @reference is literal text. Never arm completion,
            // a hidden review, an automatic file read or a slash command.
            self.file_menu.reset();
            self.close_overlay();
            // Up may have just replaced a different draft. Down can restore
            // that draft, including staged files. Drain buffered submission
            // shortcuts until the new selection has reached the terminal.
            self.picker_barrier |= !self.composer.is_empty() || self.has_files();
        } else if fallback_start {
            // Projected vertical motion already handled multi-row drafts
            // and selections. The first row of a wrapped draft can reach
            // here only when its cursor is already at the source start.
            self.move_to_draft_edge(false);
        }
    }
}

#[cfg(test)]
mod tests;
