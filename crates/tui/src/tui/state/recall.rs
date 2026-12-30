//! An in-memory list of confirmed drafts for the owning chat. Persisted
//! user-role rows can also be steers, worker results and expanded commands.
//! They must never become editable merely because they appear in a transcript.
use std::{
    fmt,
    sync::{Arc, Weak},
};

use super::{
    edit::Editor, marks::Marks, AppState, Composer, NoticeKind, QueueOrigin, Submission,
    TranscriptEntry,
};
use crate::tui::{credentials, editor::ProtectedValues, fork_picker::unsafe_character};
use opencode_storage::repository::{SessionRecord, SqliteRepository};
use uuid::Uuid;

const MAX_ENTRIES: usize = 50;
const MAX_ENTRY_BYTES: usize = 64 * 1024;
const MAX_TOTAL_BYTES: usize = 1024 * 1024;

// Only a host handling an actual recall has authority to validate a
// reopened entry. No connection, key or provider handle lives on a tab.
pub(in crate::tui) type Validator<'a> = &'a dyn Fn(&AppState, Receipt, &str) -> bool;

#[derive(Clone, Copy)]
pub(in crate::tui) struct Receipt {
    session: Uuid,
    created: i64,
    message: Uuid,
    part: Uuid,
    sent: i64,
}

impl Receipt {
    pub(in crate::tui) fn matches(
        self,
        repo: &SqliteRepository,
        owner: &SessionRecord,
        text: &str,
    ) -> bool {
        owner.id == self.session
            && owner.created_at == self.created
            && repo
                .interactive_prompt_matches(owner, self.message, self.part, self.sent, text)
                .unwrap_or(false)
    }
}

#[derive(Clone, Default)]
pub(super) struct Prompts {
    // An append or replacement can change a palette step's destination
    // even when the editor and the foreground job are unchanged.
    revision: Arc<()>,
    text: Vec<String>,
    // An entry is eligible for keyboard recall only when it was sent from
    // this chat's interactive composer. Keep its original presentation marks.
    local: Vec<Option<Arc<Marks>>>,
    // A prefix only. Typed entries supersede a matching last reference
    // and FIFO eviction retires the corresponding oldest reference.
    reopened: Vec<Receipt>,
    // The first Up may have moved the caret before the second Up parks
    // this draft. That intermediate movement must not replace its cursor.
    edge: Option<Box<DraftEdge>>,
    discarded: usize,
    bytes: usize,
}

#[derive(Clone)]
struct DraftEdge {
    draft: Weak<()>,
    cursor: usize,
    selection: super::edit::Selection,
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
        self.insert(prompt, marks, None);
    }

    fn insert(&mut self, prompt: &str, marks: Option<Marks>, receipt: Option<Receipt>) {
        if prompt.len() > MAX_ENTRY_BYTES
            || prompt.trim().is_empty()
            || prompt.split('\n').count() > 1000
            || credentials::reserved(prompt)
        {
            return;
        }
        self.revision = Arc::new(());
        let marks = marks.map(Arc::new);
        if self.text.last().is_some_and(|last| last == prompt) {
            if let Some(previous) = self.local.last_mut() {
                *previous = marks;
            }
            self.reopened.truncate(self.text.len() - 1);
        } else {
            self.bytes += prompt.len();
            self.text.push(prompt.to_owned());
            self.local.push(marks);
        }
        if let Some(receipt) = receipt {
            self.reopened.push(receipt);
        }
        while self.text.len() > MAX_ENTRIES || self.bytes > MAX_TOTAL_BYTES {
            self.bytes -= self.text.remove(0).len();
            self.local.remove(0);
            if !self.reopened.is_empty() {
                self.reopened.remove(0);
            }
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
        let (marks, local) = origin.into_recall(&prompt);
        self.record_marked(prompt, marks, local)
    }

    fn record_marked(&mut self, text: String, marks: Marks, local: bool) -> Submission {
        let submission = marks.submission(text);
        self.history.push(&submission.text, local.then_some(marks));
        submission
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

    fn history_target(
        &self,
        next: bool,
        accept: impl Fn(&str, bool, Option<Receipt>) -> bool,
    ) -> Option<usize> {
        if next && self.history_pos.is_none() {
            return None;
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
                    && accept(
                        prompt,
                        self.history.local[*index].is_some(),
                        self.history.reopened.get(*index).copied(),
                    )
            });
        let target = if next {
            choices.next()
        } else {
            choices.next_back()
        };
        target.map(|(index, _)| index)
    }

    fn move_history(&mut self, next: bool, target: Option<usize>, start: bool) -> bool {
        if let Some(index) = target {
            if self.history_pos.is_none() {
                if let Some(edge) = self.history.edge.take().filter(|edge| {
                    start && self.cursor == 0 && edge.draft.ptr_eq(&self.projection_revision())
                }) {
                    self.cursor = edge.cursor;
                    self.edit.selection = edge.selection;
                }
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
            self.chars = self.history.text[index].chars().collect();
            self.cursor = if start { 0 } else { self.chars.len() };
            return true;
        }
        if !next || self.history_pos.is_none() {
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

    pub(in crate::tui) fn history_revision(&self) -> Weak<()> {
        Arc::downgrade(&self.history.revision)
    }

    pub(in crate::tui) fn has_prompt_history(&self) -> bool {
        self.history.local.iter().any(Option::is_some)
    }

    pub(in crate::tui) fn recalling_prompt(&self) -> bool {
        self.history_pos.is_some() && self.parked.is_some()
    }

    /// Previous programmatic history entry, preserving the in-progress draft.
    pub fn history_prev(&mut self) -> bool {
        let target = self.history_target(false, |_, _, saved| saved.is_none());
        self.move_history(false, target, false)
    }

    /// Next programmatic entry, or restore the saved draft at the newest.
    pub fn history_next(&mut self) -> bool {
        let target = self.history_target(true, |_, _, saved| saved.is_none());
        self.move_history(true, target, false)
    }

    /// In-process prompts only. Reopened entries are unavailable to forks
    /// and programmatic navigation without a current host receipt.
    pub fn history(&self) -> &[String] {
        &self.history.text[self.history.reopened.len()..]
    }

    fn reopened_edge(&mut self, end: bool) -> bool {
        if self.cursor == if end { self.chars.len() } else { 0 } {
            return false;
        }
        if self.history_pos.is_none() && !end {
            self.history.edge = Some(Box::new(DraftEdge {
                draft: self.projection_revision(),
                cursor: self.cursor,
                selection: self.edit.selection.clone(),
            }));
        } else if self
            .history_pos
            .and_then(|at| at.checked_sub(self.history.discarded))
            .is_none_or(|i| i >= self.history.reopened.len())
        {
            return false;
        }
        self.buffer_edge(end, false);
        true
    }
}

// Check the same restrictions at admission and recall, including current
// redaction values. Mentions can acquire new meanings after a restart.
fn plain(text: &str) -> bool {
    crate::tui::fork_picker::editable_text(text)
        && text.split('\n').count() <= 1000
        && !text.trim().is_empty()
        && !text.lines().any(credentials::reserved)
        && !text.split_whitespace().any(|token| token.starts_with('@'))
}

impl AppState {
    pub(in crate::tui) fn interactive_text(
        &self,
        protect: impl FnOnce() -> Option<ProtectedValues>,
    ) -> Option<String> {
        if self.has_files() || !self.composer.plain_queue_input() {
            return None;
        }
        let raw = self.composer.text();
        let text = raw.trim();
        if !plain(text) {
            return None;
        }
        let protected = protect()?;
        if protected.contains(text) {
            return None;
        }
        let redactor = protected.output_redactor();
        (!redactor.is_active() || redactor.redact(text) == text).then(|| text.to_owned())
    }

    fn displayed_prompt(&self, message: Uuid, sent: i64) -> Option<&str> {
        let &(index, created) = self.prompt_times.get(&message)?;
        if created != sent
            || self.prompt_rows.get(&index) != Some(&message)
            || self.partial_prompts.contains(&index)
            || self.retained_only.contains(&message)
        {
            return None;
        }
        match self.transcript.get(index)? {
            TranscriptEntry::User { text } => Some(text),
            _ => None,
        }
    }

    pub(super) fn reopen_prompt_history(
        &mut self,
        repo: &SqliteRepository,
        session: &SessionRecord,
    ) {
        if self.worker_parent.is_some()
            || self.session_id != Some(session.id)
            || !self.composer.history.text.is_empty()
            || self.composer.history_pos.is_some()
            || !self
                .tabs
                .find(session.id)
                .is_some_and(|tab| tab.owns(session))
        {
            return;
        }
        let Ok(references) = repo.interactive_prompt_refs(session) else {
            return;
        };
        let mut history = Prompts::default();
        for (message, part, sent) in references {
            let Some(text) = self
                .displayed_prompt(message, sent)
                .filter(|text| plain(text))
            else {
                continue;
            };
            let receipt = Receipt {
                session: session.id,
                created: session.created_at,
                message,
                part,
                sent,
            };
            history.insert(text, Some(Marks::default()), Some(receipt));
        }
        self.composer.history = history;
    }

    /// Handle visual movement before consulting protected prompt history.
    pub(in crate::tui) fn move_prompt_row(&mut self, next: bool, land_on_end: bool) -> bool {
        if self.composer.is_empty()
            || !(self.vertical(next, false)
                || next
                    && land_on_end
                    && (self.composer.reopened_edge(true) || self.move_to_draft_edge(true)))
        {
            return false;
        }
        self.refresh_completion_overlay();
        true
    }

    fn finish_recall(&mut self) {
        // A recalled @reference is literal text. Never arm completion,
        // a hidden review, an automatic file read or a slash command.
        self.file_menu.reset();
        self.close_overlay();
        // Up may have just replaced a different draft. Down can restore
        // that draft, including staged files. Drain buffered submission
        // shortcuts until the new selection has reached the terminal.
        self.picker_barrier |= !self.composer.is_empty() || self.has_files();
    }

    /// The checked palette decision returns to the parked editor directly.
    /// No intervening sent prompts need to be exposed or reloaded.
    pub(in crate::tui) fn return_to_draft(&mut self) {
        if self.composer.move_history(true, None, false) {
            self.finish_recall();
            self.picker_barrier = true;
            self.history_barrier = true;
            self.suppress_repeat = true;
        }
    }

    pub(in crate::tui) fn recall_prompt(
        &mut self,
        next: bool,
        fallback_start: bool,
        verify: Option<Validator<'_>>,
        protect: impl FnOnce() -> Result<ProtectedValues, &'static str>,
    ) {
        if self.worker_parent.is_some()
            || !self.prompt_available()
            || !self.overlay.is_none()
            || (next && self.composer.history_pos.is_none())
        {
            return;
        }
        let changed = if self.composer.history.text.is_empty() {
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
            let target = self.composer.history_target(next, |text, local, receipt| {
                local
                    && !text.trim_start().starts_with(['/', '!'])
                    && !text.chars().any(unsafe_character)
                    && !opencode_core::agent::contains_background_result(text)
                    && !text.lines().any(credentials::reserved)
                    && !protected.contains(text)
                    && (!redactor.is_active() || redactor.redact(text) == text)
                    && receipt.is_none_or(|r| {
                        self.session_id == Some(r.session)
                            && self.displayed_prompt(r.message, r.sent) == Some(text)
                            && verify.is_some_and(|verify| verify(self, r, text))
                    })
            });
            // In-process entries retain their one-key behavior. When Up
            // enters reopened history it first lands on the source edge.
            let start =
                fallback_start && target.is_some_and(|i| i < self.composer.history.reopened.len());
            if start && self.composer.reopened_edge(false) {
                return;
            }
            self.composer.move_history(next, target, start)
        };
        if changed {
            self.finish_recall();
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
