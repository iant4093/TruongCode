//! Draft-local editor. The only persistent indices are offsets in the source
//! character vector, never byte offsets, terminal columns or preview offsets.
use super::{marks::Marks, AppState, Composer, NoticeKind};
use crate::tui::tabs::Identity;
use std::{collections::VecDeque, fmt, ops::Range, sync::Weak};
use uuid::Uuid;

mod layout;

// Bound both tiny edits and whole-draft replacements. A change records only
// removed text, never a copy of the entire draft for every keystroke.
const MAX_EDITS: usize = 100;
const MAX_CHANGED_CHARS: usize = 128 * 1024;

#[derive(Clone, Default, Debug)]
pub(super) struct Selection {
    pub(super) anchor: Option<usize>,
    pub(super) right: usize,
    // Undo, history and other tabs can restore this selection under
    // different measurements. Only source offsets survive a width change.
    wide_emoji: bool,
    column: Option<usize>,
    wrap_end: bool,
}

#[derive(Clone)]
struct Change {
    span: Range<usize>,
    removed: Vec<char>,
    external: bool,
    marks: Marks,
    // A queue append is the same bounded text edit, with an origin
    // but no second copy of the prompt.
    appended: Option<(Identity, usize)>,
    cursor: usize,
    selection: Selection,
}

impl Change {
    fn size(&self) -> usize {
        self.span.len().saturating_add(self.removed.len())
    }
}

#[derive(Clone)]
pub(super) struct PathPaste {
    pub(super) span: Range<usize>,
    pub(super) session: Uuid,
    pub(super) batch: Uuid,
    revision: Weak<()>,
}

#[derive(Clone, Default)]
pub(super) struct Editor {
    pub(super) selection: Selection,
    // This is a view selection, never part of a raw range or undo entry.
    pub(super) selected_file: Option<Box<super::marks::SelectedFile>>,
    undo: VecDeque<Change>,
    redo: Vec<Change>,
    typing: bool,
    // Only a contiguous run of character keys can precede a path paste.
    // Neither the run nor the paste is copied into the undo journal.
    typed_end: usize,
    path_paste: Option<Box<PathPaste>>,
    pub(super) private: bool,
    pub(super) external_input: bool,
}

// Never expose erased text through diagnostics.
impl fmt::Debug for Editor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Editor")
            .field("selection", &self.selection)
            .field("undo", &self.undo.len())
            .field("redo", &self.redo.len())
            .finish_non_exhaustive()
    }
}

impl Editor {
    /// Whether the journal can still reach its original state.
    fn save(&mut self, change: Change, typing: bool) -> bool {
        self.redo.clear();
        if self.typing && typing && change.removed.is_empty() {
            if let Some(previous) = self.undo.back_mut().filter(|previous| {
                previous.span.end == change.span.start && previous.size() < MAX_CHANGED_CHARS
            }) {
                previous.span.end = change.span.end;
            } else {
                self.undo.push_back(change);
            }
        } else {
            self.undo.push_back(change);
        }
        self.typing = typing;
        let mut total = self.undo.iter().map(Change::size).sum::<usize>();
        let intact = self.undo.len() <= MAX_EDITS && total <= MAX_CHANGED_CHARS;
        while self.undo.len() > MAX_EDITS || total > MAX_CHANGED_CHARS {
            let Some(old) = self.undo.pop_front() else {
                break;
            };
            total -= old.size();
        }
        intact
    }
}

impl Composer {
    /// An approved append changes the displayed caret without editing
    /// the draft. Do not coalesce the next character with earlier typing.
    pub(super) fn finish_typing(&mut self) {
        self.edit.typing = false;
    }

    pub(in crate::tui) fn start_shell_edit(&mut self) {
        self.clear();
        self.edit.private = true;
    }

    pub(in crate::tui) fn has_draft_edits(&self) -> bool {
        !self.edit.undo.is_empty() || !self.edit.redo.is_empty()
    }

    // Replacing a reviewed bare slash is safe only if it was the one
    // addition to an empty field. An earlier delete or a saved redo
    // would otherwise disappear with the old editor.
    pub(in crate::tui) fn isolated_side_command(&self) -> bool {
        self.plain_queue_input()
            && self.parked.is_none()
            && self.edit.selection.anchor.is_none()
            && self.edit.redo.is_empty()
            && self.edit.undo.len() == 1
            && self.edit.undo.front().is_some_and(|change| {
                change.span == (0..self.chars.len())
                    && change.removed.is_empty()
                    && change.appended.is_none()
                    && change.selection.anchor.is_none()
                    && change.cursor == 0
            })
    }

    /// Selected characters, in source order, excluding the end.
    pub fn selection(&self) -> Option<Range<usize>> {
        let anchor = self.edit.selection.anchor?;
        (anchor != self.cursor).then(|| anchor.min(self.cursor)..anchor.max(self.cursor))
    }

    pub(super) fn place(&mut self, to: usize, extend: bool) {
        self.clear_file_selection();
        self.edit.path_paste = None;
        let anchor = extend.then(|| self.edit.selection.anchor.unwrap_or(self.cursor));
        self.cursor = to.min(self.chars.len());
        self.edit.selection = Selection {
            anchor,
            ..Default::default()
        };
        self.edit.typing = false;
    }

    pub(in crate::tui) fn deselect(&mut self) {
        self.place(self.cursor, false);
    }

    pub(in crate::tui) fn clear_file_selection(&mut self) {
        self.edit.selected_file = None;
    }

    pub(in crate::tui) fn point_at_attachment(
        &mut self,
        anchor: usize,
        (to, right): (usize, usize),
    ) {
        self.place(anchor, false);
        self.place(to, anchor != to);
        self.edit.selection.right = right;
    }

    pub(in crate::tui) fn select_all(&mut self) {
        self.place(0, false);
        self.place(self.chars.len(), true);
    }

    pub(in crate::tui) fn select_drag(&mut self, span: Range<usize>, forward: bool) {
        let Range { start, end } = span;
        self.place(if forward { start } else { end }, false);
        self.place(if forward { end } else { start }, true);
    }

    fn replace(
        &mut self,
        span: Range<usize>,
        inserted: impl ExactSizeIterator<Item = char>,
        typing: bool,
    ) {
        if span.is_empty() && inserted.len() == 0 {
            return;
        }
        let start = span.start;
        let end = start + inserted.len();
        self.edit.typed_end = 0;
        self.edit.path_paste = None;
        let marks = self.marks.clone();
        let external = self.edit.external_input;
        let replacing_all = span.start == 0 && span.end == self.chars.len();
        // An undo must recover the original clipboard restriction. Only
        // replacing the entire draft can remove it, and privacy marks on
        // this edit journal must survive even a complete deletion.
        if replacing_all {
            self.marks.native_command = false;
            self.marks.no_queue_merge = false;
            self.marks.mixed_path = false;
        } else if self.history_pos.is_some()
            || self.edit.external_input
            || self.restored_steer.is_some()
        {
            self.marks.no_queue_merge = true;
        }
        let right = if span.start == self.cursor {
            self.attachment_right()
        } else {
            0
        };
        self.clear_file_selection();
        let right = self.marks.edit_at(span.clone(), inserted.len(), right);
        let removed: Vec<_> = self.chars.splice(span, inserted).collect();
        // Edits to a launch prompt can still leave its original text in
        // place. Only a different, complete replacement starts a local
        // draft. Undo and redo restore the origin alongside the text.
        if external && replacing_all && self.chars != removed {
            self.edit.external_input = false;
        }
        let selection = std::mem::take(&mut self.edit.selection);
        self.edit.selection.right = right;
        if self.edit.private
            || !self.edit.save(
                Change {
                    span: start..end,
                    removed,
                    external,
                    marks,
                    appended: None,
                    cursor: self.cursor,
                    selection,
                },
                typing,
            )
        {
            self.parked = None;
        }
        self.cursor = end;
        self.history_pos = None;
    }

    pub(in crate::tui) fn append_waiting(&mut self, origin: Identity, index: usize, prompt: &str) {
        let end = self.chars.len();
        // The queue and composer eligibility checks exclude private
        // editors and limit this edit well below MAX_CHANGED_CHARS.
        self.replace_token(end, end, &format!("\n\n{prompt}"));
        if let Some(edit) = self.edit.undo.back_mut() {
            edit.appended = Some((origin, index));
        }
    }

    pub(in crate::tui) fn undo_edit(&mut self, redo: bool) {
        self.clear_file_selection();
        let next = if redo {
            self.edit.redo.pop()
        } else {
            self.edit.undo.pop_back()
        };
        let Some(change) = next else { return };
        self.edit.typed_end = 0;
        self.edit.path_paste = None;
        // Capture the inverse here, after a picker or paste has added marks.
        let inverse = Change {
            span: change.span.start..change.span.start + change.removed.len(),
            removed: self.chars.splice(change.span, change.removed).collect(),
            external: std::mem::replace(&mut self.edit.external_input, change.external),
            marks: std::mem::replace(&mut self.marks, change.marks),
            appended: None,
            cursor: std::mem::replace(&mut self.cursor, change.cursor),
            selection: std::mem::replace(&mut self.edit.selection, change.selection),
        };
        self.marks.invalidate_projection();
        self.edit.typing = false;
        self.history_pos = None;
        if !redo && self.edit.undo.is_empty() {
            self.resume_recall();
        }
        if change.appended.is_some() {
            // The row is waiting again. Removing it needs a new visible
            // queue review, never an editor Redo against a different list.
            self.edit.redo.clear();
        } else if redo {
            self.edit.undo.push_back(inverse);
        } else {
            self.edit.redo.push(inverse);
        }
    }

    fn replace_range(&self) -> Range<usize> {
        self.selection().unwrap_or(self.cursor..self.cursor)
    }

    /// Insert one character or replace the selected range.
    pub fn insert_char(&mut self, ch: char) {
        let span = self.replace_range();
        let direct = self.edit.typed_end == self.chars.len()
            && self.cursor == self.chars.len()
            && self.edit.selection.anchor.is_none()
            && !ch.is_control();
        let typing = !ch.is_whitespace();
        self.replace(span, std::iter::once(ch), typing);
        if direct {
            self.edit.typed_end = self.cursor;
        }
    }

    pub(super) fn directly_typed_prefix(&self) -> bool {
        self.edit.typed_end == self.chars.len()
            && self.cursor == self.chars.len()
            && self.edit.selection.anchor.is_none()
            && self.chars.last() == Some(&' ')
    }

    pub(super) fn note_path_paste(&mut self, start: usize, session: Uuid, batch: Uuid) {
        self.edit.path_paste = Some(Box::new(PathPaste {
            span: start..self.cursor,
            session,
            batch,
            revision: self.projection_revision(),
        }));
    }

    pub(super) fn path_paste(&self) -> Option<&PathPaste> {
        let paste = self.edit.path_paste.as_deref()?;
        let span = &paste.span;
        let change = self.edit.undo.back()?;
        (span.end == self.cursor
            && self.cursor == self.chars.len()
            && self.edit.selection.anchor.is_none()
            && paste.revision.ptr_eq(&self.projection_revision())
            && self.edit.redo.is_empty()
            && change.span == *span
            && change.cursor == span.start
            && change.selection.anchor.is_none()
            && change.removed.is_empty()
            && change.appended.is_none())
        .then_some(paste)
    }

    /// Consume exactly one verified append on successful staging. Ordinary
    /// undo would expose the path again via redo or restore a parked draft.
    pub(in crate::tui) fn stage_path_paste(
        &mut self,
        span: &Range<usize>,
        stage: impl FnOnce() -> bool,
    ) -> bool {
        if self.path_paste().is_none_or(|paste| &paste.span != span) {
            return false;
        }
        let Some(change) = self.edit.undo.pop_back() else {
            return false;
        };
        if !stage() {
            self.edit.undo.push_back(change);
            return false;
        }
        self.chars.truncate(change.cursor);
        self.cursor = change.cursor;
        self.edit.selection = change.selection;
        self.edit.external_input = change.external;
        self.marks = change.marks;
        self.marks.invalidate_projection();
        self.edit.typed_end = self.cursor;
        self.edit.path_paste = None;
        true
    }

    /// Insert a string or replace the selection in one undoable edit.
    pub fn insert_str(&mut self, text: &str) {
        if !text.is_empty() {
            self.replace(
                self.replace_range(),
                text.chars().collect::<Vec<_>>().into_iter(),
                false,
            );
        }
    }

    /// Replace a char range with replacement, placing the cursor after it.
    pub fn replace_token(&mut self, start: usize, end: usize, replacement: &str) {
        let len = self.chars.len();
        let start = start.min(len);
        let end = end.min(len).max(start);
        self.replace(
            start..end,
            replacement.chars().collect::<Vec<_>>().into_iter(),
            false,
        );
    }
}

impl Composer {
    fn logical_line(&self) -> Range<usize> {
        let start = self.chars[..self.cursor]
            .iter()
            .rposition(|&ch| ch == '\n')
            .map_or(0, |n| n + 1);
        let end = self.chars[self.cursor..]
            .iter()
            .position(|&ch| ch == '\n')
            .map_or(self.chars.len(), |n| self.cursor + n);
        start..end
    }

    fn word_boundary(&self, forward: bool) -> usize {
        let mut at = self.cursor;
        // Whitespace delimits words, including arguments and paths. Do not
        // silently delete into a neighbouring logical line.
        let next = |at: usize| {
            if forward {
                self.chars.get(at)
            } else {
                at.checked_sub(1).and_then(|n| self.chars.get(n))
            }
        };
        let step = |n: usize| if forward { n + 1 } else { n - 1 };
        if next(at) == Some(&'\n') {
            return step(at);
        }
        while next(at).is_some_and(|&c| c != '\n' && c.is_whitespace()) {
            at = step(at);
        }
        while next(at).is_some_and(|c| !c.is_whitespace()) {
            at = step(at);
        }
        at
    }

    pub(in crate::tui) fn horizontal(&mut self, forward: bool, word: bool, extend: bool) {
        if !extend && !word {
            if let Some(span) = self.selection() {
                self.place(if forward { span.end } else { span.start }, false);
                return;
            }
        }
        let next = if word {
            self.word_boundary(forward)
        } else {
            self.cluster_boundary(forward)
        };
        self.place(self.file_edge(next, forward), extend);
    }

    /// Move one displayed character left or collapse a selection.
    pub fn move_left(&mut self) {
        self.horizontal(false, false, false);
    }

    /// Move one displayed character right or collapse a selection.
    pub fn move_right(&mut self) {
        self.horizontal(true, false, false);
    }

    pub(in crate::tui) fn line_edge(&mut self, end: bool, extend: bool) {
        let span = self.logical_line();
        self.place(if end { span.end } else { span.start }, extend);
        if !end {
            self.before_attachments();
        }
    }

    pub(in crate::tui) fn select_buffer_edge(&mut self, end: bool) {
        self.buffer_edge(end, true);
    }

    pub(in crate::tui) fn buffer_edge(&mut self, end: bool, extend: bool) {
        self.place(if end { self.chars.len() } else { 0 }, extend);
        if !end {
            self.before_attachments();
        }
    }

    /// Move the cursor to the start of the current logical line.
    pub fn home(&mut self) {
        self.line_edge(false, false);
    }

    /// Move the cursor to the end of the current logical line.
    pub fn end(&mut self) {
        self.line_edge(true, false);
    }

    fn erase(&mut self, span: Range<usize>) -> bool {
        if span.is_empty() {
            return false;
        }
        // Only user-directed erasure expands across a token. A caller
        // replacing an explicit range still edits exactly the requested span.
        let span = self.file_edge(span.start, false)..self.file_edge(span.end, true);
        self.replace(span, std::iter::empty(), false);
        true
    }

    fn erase_to(&mut self, to: usize) -> bool {
        self.erase(self.cursor.min(to)..self.cursor.max(to))
    }

    /// The expected length after a direct Backspace on a plain typed
    /// line. Never infer ownership from a selection or a protected token.
    pub(in crate::tui) fn typed_backspace_end(&self) -> Option<usize> {
        (self.cursor > 0 && self.cursor == self.chars.len() && self.plain_queue_input())
            .then(|| self.cluster_boundary(false))
    }

    /// Delete the selection or the preceding character.
    pub fn backspace(&mut self) -> bool {
        if let Some(span) = self.selection() {
            return self.erase(span);
        }
        self.erase_to(self.cluster_boundary(false))
    }

    /// Delete the selection or the next character.
    pub fn delete(&mut self) -> bool {
        if let Some(span) = self.selection() {
            return self.erase(span);
        }
        self.erase_to(self.cluster_boundary(true))
    }

    pub(in crate::tui) fn delete_word(&mut self, forward: bool) {
        if let Some(span) = self.selection() {
            self.erase(span);
        } else {
            self.erase_to(self.word_boundary(forward));
        }
    }

    pub(in crate::tui) fn delete_previous_word(&mut self) {
        self.delete_word(false);
    }

    pub(in crate::tui) fn delete_line(&mut self, to_end: Option<bool>) {
        if let Some(span) = self.selection() {
            self.erase(span);
            return;
        }
        let mut span = self.logical_line();
        if let Some(end) = to_end {
            self.erase_to(if end { span.end } else { span.start });
        } else {
            if span.end < self.chars.len() {
                span.end += 1;
            } else {
                span.start = span.start.saturating_sub(1);
            }
            self.erase(span);
        }
    }
}

#[cfg(test)]
mod tests;

impl AppState {
    pub(in crate::tui) fn undo_draft_edit(&mut self, redo: bool, press: bool) {
        let pending = self.composer.edit.undo.back().and_then(|edit| {
            let (origin, index) = edit.appended?;
            Some((origin, index, edit.span.clone()))
        });
        if let Some((origin, index, span)) = pending.filter(|_| !redo) {
            if !press {
                return;
            }
            let text = self
                .composer
                .chars
                .get(span)
                .and_then(|inserted| inserted.strip_prefix(&['\n', '\n']))
                .map(|chars| chars.iter().collect::<String>());
            if !text.is_some_and(|prompt| self.return_merged_prompt(origin, index, prompt)) {
                let mut warning =
                    "Can't return this prompt to the paused queue. Draft kept.".to_owned();
                if self
                    .tabs
                    .find(origin.id)
                    .is_some_and(|tab| tab.identity() == origin)
                {
                    if let Some(key) = self.queue_review_hint(origin.id) {
                        warning.push_str(&format!(" Check {key} before undoing."));
                    }
                }
                self.push_notice(NoticeKind::Warning, warning);
                return;
            }
            self.history_barrier = true;
            self.clipboard_barrier = true;
        }
        let was_browsing = self.composer.history_pos.is_some();
        self.composer.undo_edit(redo);
        if !was_browsing && self.composer.history_pos.is_some() {
            self.picker_barrier = true;
        }
    }
}
