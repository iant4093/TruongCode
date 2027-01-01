//! Draft-local character ranges. The composer always owns the full input.
//! Only the renderer gets abbreviated text, never the runner or editor.
use std::{
    borrow::Cow,
    fmt,
    ops::Range,
    sync::{Arc, OnceLock, Weak},
};

use super::{AppState, Composer, Effect, NoticeKind, SteerDraft, UserShell};
use crate::tui::media::MediaAction;
use uuid::Uuid;

const MAX_MARKS: usize = 64;

#[derive(Clone)]
enum Kind {
    Paste {
        lines: usize,
        folded: bool,
    },
    File {
        label: std::sync::Arc<str>,
        included: bool,
    },
    /// Only an explicit choice creates this local annotation. The token
    /// stays ordinary visible text in messages, never a delegation request.
    Worker(Arc<str>),
}

#[derive(Clone)]
struct Mark {
    span: Range<usize>,
    kind: Kind,
}

/// A saved reference is a byte range in the visible draft, never a
/// second copy of a name, an attachment, or authority to read a file.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SavedReference {
    start: usize,
    end: usize,
    worker: bool,
}

impl SavedReference {
    pub(super) fn label<'a>(&self, text: &'a str) -> Option<(usize, bool, &'a str)> {
        let label = text.get(self.start..self.end)?;
        Some((text[..self.start].chars().count() + 1, self.worker, label))
    }
}

/// A source position per staged ordinal. The credential, attachment
/// bytes and name never enter this journal or any of its undo copies.
#[derive(Clone)]
struct Anchors {
    session: Uuid,
    batch: Uuid,
    // In display order, including when typing joins two labels.
    points: Vec<Anchor>,
    show_empty: bool,
}

#[derive(Clone, Copy)]
struct Anchor {
    at: usize,
    index: usize,
}

#[derive(Clone)]
pub(super) struct SelectedFile {
    index: usize,
    width: usize,
    epoch: u64,
    revision: Weak<()>,
}

/// Several labels can occupy the same source boundary. Keep the count
/// to the caret's right, independent of label length and wrapping.
fn boundary(points: &[Anchor], at: usize, right: usize) -> usize {
    let end = points.partition_point(|p| p.at <= at);
    end.saturating_sub(right)
        .max(points.partition_point(|p| p.at < at))
}

/// Origins move with their queue rows, including identical text with
/// different selections. Never keep an editor journal, live authority or
/// attachment here. The digest binds the bounded metadata to its row text.
#[derive(Clone)]
pub(in crate::tui) struct QueueOrigin {
    pub(in crate::tui) mergeable: bool,
    editor: Option<Box<QueuedEditor>>,
}

#[derive(Clone)]
struct QueuedEditor {
    digest: blake3::Hash,
    cursor: usize,
    marks: Marks,
    external: bool,
    warning: Option<super::RestoredSteer>,
}

impl QueueOrigin {
    pub(in crate::tui) fn plain() -> Self {
        Self {
            mergeable: true,
            editor: None,
        }
    }

    fn current(&self, text: &str) -> bool {
        // Only a plain row returned by Undo Merge needs no editor metadata.
        self.editor.as_ref().map_or(self.mergeable, |row| {
            row.digest == blake3::hash(text.as_bytes())
        })
    }

    pub(in crate::tui) fn summary<'a>(&self, text: &'a str, fold: bool) -> Option<Cow<'a, str>> {
        self.current(text).then(|| match &self.editor {
            Some(row) => row.marks.summary(text, fold),
            None => Cow::Borrowed(text),
        })
    }

    pub(super) fn into_recall(self, text: &str) -> (Marks, bool) {
        if !self.current(text) {
            return (Marks::default(), false);
        }
        self.editor.map_or_else(
            || (Marks::default(), true),
            |row| (row.marks, !row.external),
        )
    }
}

#[derive(Clone, Default)]
pub(super) struct Marks {
    // Keep a typed command bound to its exact client through undo, prompt
    // recall, stashing and restoring a draft. Never resolve it by name again
    // after a reconnect or collision unless the user edits the command.
    pub(super) mcp_pin: Option<crate::tui::mcp_prompt::Pin>,
    // A range can disappear when edited even if most of its contents
    // remain. Keep file excerpts and MCP arguments out of saved copies.
    pub(super) memory_only: bool,
    // Native paste provenance travels with undo, redo and stashed drafts.
    // This command-shaped text can be edited, never run as a shortcut.
    pub(super) native_command: bool,
    // Even a short paste that needs no folding stays distinct from
    // ordinary typing for a queue merge. Travels with the undo journal.
    pub(super) no_queue_merge: bool,
    // Never reinterpret a combination of existing prose and clipboard
    // text as one filename if their boundary can no longer be proven.
    pub(super) mixed_path: bool,
    entries: Vec<Mark>,
    attachments: Option<Box<Anchors>>,
    expand_new_pastes: bool,
    // Only painted folds and multiline prompts need an identity. Do not
    // retain any draft characters in pointer targets or hash their contents.
    projection: OnceLock<Arc<()>>,
}

impl fmt::Debug for Marks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Marks")
            .field("count", &self.entries.len())
            .finish_non_exhaustive()
    }
}

const AMBIGUOUS_EDIT: &str = "Ambiguous references in the edit. Your draft was kept.";

impl Mark {
    fn bounded(&self, prompt: &str, span: &Range<usize>) -> bool {
        let left = prompt[..span.start].chars().next_back();
        if let Kind::Worker(label) = &self.kind {
            // The skill scanner accepts punctuation after a worker name.
            let boundary = |ch: char| ch.is_whitespace() || ch == '\u{feff}';
            left.is_none_or(boundary)
                && prompt.get(span.clone()) == Some(label.as_ref())
                && prompt[span.start..]
                    .split(boundary)
                    .next()
                    .is_some_and(|token| {
                        opencode_tools::skill::mention_stem(token) == label.as_ref()
                    })
        } else {
            left.is_none_or(char::is_whitespace)
                && prompt[span.end..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace)
        }
    }

    /// Find only complete occurrences. Searching by the first character
    /// also finds overlapping names such as "a a" within "a a a".
    fn unique(&self, prompt: &str, label: &str) -> Result<Option<Range<usize>>, &'static str> {
        let Some(first) = label.chars().next() else {
            return Ok(None);
        };
        let mut hits = prompt.match_indices(first).filter_map(|(start, _)| {
            let span = start..start + label.len();
            (prompt.get(span.clone()) == Some(label) && self.bounded(prompt, &span)).then_some(span)
        });
        let found = hits.next();
        if hits.next().is_some() {
            return Err(AMBIGUOUS_EDIT);
        }
        Ok(found)
    }
}

fn paste_label(lines: usize, chars: usize) -> String {
    if lines > 1 {
        format!("[Pasted {lines} lines]")
    } else {
        format!("[Pasted {chars} chars]")
    }
}

impl Marks {
    /// An inactive draft has no caret to reveal a folded block. Project
    /// the same character spans for both browsing and search. Explicit
    /// reviews and delivery always use the original text.
    pub(super) fn summary<'a>(&self, text: &'a str, fold: bool) -> Cow<'a, str> {
        if !fold || !self.has_folded_paste() {
            return Cow::Borrowed(text);
        }
        let mut chars = text.chars();
        let mut position = 0;
        let mut summary = String::new();
        for mark in &self.entries {
            let Kind::Paste {
                lines,
                folded: true,
            } = mark.kind
            else {
                continue;
            };
            let span = &mark.span;
            if span.start < position || span.is_empty() {
                return Cow::Borrowed("[Pasted text]");
            }
            summary.extend(chars.by_ref().take(span.start - position));
            if chars.nth(span.len() - 1).is_none() {
                return Cow::Borrowed("[Pasted text]");
            }
            summary.push_str(&paste_label(lines, span.len()));
            position = span.end;
        }
        summary.push_str(chars.as_str());
        Cow::Owned(summary)
    }

    /// Marks use character offsets. Walk the submitted text once, in order,
    /// to find byte ranges. Editing *beside* a file can join it to a longer
    /// token without intersecting the original mark, so recheck both edges.
    fn references<'a>(&'a self, prompt: &'a str) -> impl Iterator<Item = (&'a Mark, Range<usize>)> {
        let mut chars = prompt.char_indices();
        let mut position = 0;
        let mut byte_offset = move |target: usize| {
            let skip = target.checked_sub(position)?;
            if skip != 0 {
                chars.nth(skip - 1)?;
                position = target;
            }
            Some(chars.offset())
        };
        self.entries.iter().filter_map(move |mark| {
            if matches!(mark.kind, Kind::Paste { .. }) {
                return None;
            }
            let span = byte_offset(mark.span.start)?..byte_offset(mark.span.end)?;
            mark.bounded(prompt, &span).then_some((mark, span))
        })
    }

    fn occupied_mentions<'a>(
        &'a self,
        prompt: &'a str,
    ) -> impl Iterator<Item = (&'a Mark, Range<usize>)> {
        self.references(prompt)
            .filter(|(_, span)| prompt[span.clone()].contains('@'))
    }

    pub(super) fn save_references(&self, text: &str) -> Option<Vec<SavedReference>> {
        let mut references = Vec::new();
        for (mark, span) in self.references(text) {
            let (label, worker) = match &mark.kind {
                Kind::Worker(label) => (label, true),
                Kind::File {
                    label,
                    included: false,
                } => (label, false),
                _ => return None,
            };
            if text.get(span.clone()) != Some(label.as_ref()) {
                return None;
            }
            references.push(SavedReference {
                start: span.start,
                end: span.end,
                worker,
            });
        }
        // A joined or otherwise unrepresentable choice cannot silently
        // come back as an ordinary skill mention. Keep it in memory.
        let count = self
            .entries
            .iter()
            .filter(|m| !matches!(m.kind, Kind::Paste { .. }))
            .count();
        (references.len() == count).then_some(references)
    }

    pub(super) fn from_saved(text: &str, references: &[SavedReference]) -> Option<Self> {
        if references.len() > MAX_MARKS {
            return None;
        }
        let mut marks = Self::default();
        let mut byte = 0;
        let mut position = 0;
        for reference in references {
            // Require increasing, disjoint ranges on actual UTF-8 boundaries.
            let span = reference.start..reference.end;
            let label = text.get(span.clone())?;
            position += text.get(byte..span.start)?.chars().count();
            let kind = if reference.worker {
                opencode_integrations::config::validate_agent_name_format(label.strip_prefix('@')?)
                    .ok()?;
                Kind::Worker(label.into())
            } else {
                if !crate::tui::excerpt::valid_relative(label) {
                    return None;
                }
                Kind::File {
                    label: label.into(),
                    included: false,
                }
            };
            let end = position + label.chars().count();
            let mark = Mark {
                span: position..end,
                kind,
            };
            if !mark.bounded(text, &span) {
                return None;
            }
            marks.entries.push(mark);
            byte = span.end;
            position = end;
        }
        Some(marks)
    }

    fn edited(&self, original: &str, next: &str) -> Result<Self, &'static str> {
        let mut marks = self.clone();
        // Keep the ordinary edit rules for pastes and virtual attachment
        // positions. Neither their contents nor labels are inferred here.
        let before = original.chars().count();
        let after = next.chars().count();
        let head = original
            .chars()
            .zip(next.chars())
            .take_while(|(a, b)| a == b)
            .count();
        let tail = original
            .chars()
            .rev()
            .zip(next.chars().rev())
            .take(before.min(after) - head)
            .take_while(|(a, b)| a == b)
            .count();
        marks.edit(head..before - tail, after - head - tail);
        marks
            .entries
            .retain(|mark| matches!(mark.kind, Kind::Paste { .. }));
        for (mark, source) in self.references(original) {
            let label = match &mark.kind {
                Kind::File {
                    label,
                    included: false,
                }
                | Kind::Worker(label) => label.as_ref(),
                _ => continue,
            };
            if original.get(source.clone()) != Some(label) {
                continue;
            }
            let Some(target) = mark.unique(next, label)? else {
                continue;
            };
            // One surviving occurrence is still ambiguous if an earlier
            // identical literal could have been the one that survived.
            if mark.unique(original, label)? != Some(source) {
                return Err(AMBIGUOUS_EDIT);
            }
            let start = next[..target.start].chars().count();
            marks.add(start..start + mark.span.len(), mark.kind.clone());
        }
        if marks
            .entries
            .windows(2)
            .any(|pair| pair[0].span.end > pair[1].span.start)
        {
            return Err(AMBIGUOUS_EDIT);
        }
        Ok(marks)
    }

    pub(super) fn occupied(&self, prompt: &str) -> Vec<Range<usize>> {
        self.occupied_mentions(prompt)
            .map(|(_, bytes)| bytes)
            .collect()
    }

    pub(super) fn submission(&self, text: String) -> super::Submission {
        let mut occupied = Vec::new();
        let mut workers = Vec::new();
        for (mark, bytes) in self.occupied_mentions(&text) {
            if matches!(mark.kind, Kind::Worker(_)) {
                workers.push(bytes.clone());
            }
            occupied.push(bytes);
        }
        super::Submission {
            text,
            occupied,
            workers,
        }
    }

    fn queued_editor(&self, text: &str, cursor: usize, external: bool) -> Box<QueuedEditor> {
        Box::new(QueuedEditor {
            digest: blake3::hash(text.as_bytes()),
            cursor,
            external,
            warning: None,
            marks: Marks {
                memory_only: self.memory_only || self.mcp_pin.is_some(),
                native_command: self.native_command || self.mcp_pin.is_some(),
                no_queue_merge: self.no_queue_merge,
                mixed_path: self.mixed_path,
                expand_new_pastes: self.expand_new_pastes,
                entries: self.entries.clone(),
                ..Marks::default()
            },
        })
    }

    fn add(&mut self, span: Range<usize>, kind: Kind) {
        // A cap controls presentation metadata, never the payload.
        if self.entries.len() >= MAX_MARKS || span.is_empty() {
            return;
        }
        self.invalidate_projection();
        let at = self.entries.partition_point(|m| m.span.start < span.start);
        self.entries.insert(at, Mark { span, kind });
    }

    /// Move untouched ranges with edits. Reveal a range as soon as its text
    /// changes, and forget file labels whose original selection was edited.
    pub(super) fn edit(&mut self, span: Range<usize>, inserted: usize) {
        self.edit_at(span, inserted, 0);
    }

    pub(super) fn edit_at(&mut self, span: Range<usize>, inserted: usize, right: usize) -> usize {
        let mut remaining = 0;
        if let Some(anchors) = &mut self.attachments {
            // Deleting across a marker leaves an ambiguous position.
            // The staged bytes remain in their ordinary numbered strip.
            if anchors
                .points
                .iter()
                .any(|p| span.start < p.at && p.at < span.end)
            {
                self.attachments = None;
            } else {
                let pivot = boundary(
                    &anchors.points,
                    span.start,
                    if span.is_empty() { right } else { 0 },
                );
                for point in &mut anchors.points[pivot..] {
                    remaining += usize::from(point.at == span.end);
                    point.at = point.at - span.len() + inserted;
                }
            }
        }
        self.entries.retain_mut(|m| {
            if m.span.end <= span.start {
                return true;
            }
            if m.span.start < span.end {
                return false;
            }
            m.span.start = m.span.start - span.len() + inserted;
            m.span.end = m.span.end - span.len() + inserted;
            true
        });
        if self.entries.is_empty() {
            self.expand_new_pastes = false;
        }
        self.invalidate_projection();
        remaining
    }

    pub(super) fn invalidate_projection(&mut self) {
        self.projection.take();
    }

    pub(super) fn forget_attachments(&mut self) {
        self.attachments = None;
    }

    fn has_folded_paste(&self) -> bool {
        self.entries
            .iter()
            .any(|m| matches!(m.kind, Kind::Paste { folded: true, .. }))
    }

    fn toggle_pastes(&mut self) {
        self.invalidate_projection();
        self.expand_new_pastes = self.has_folded_paste();
        for mark in &mut self.entries {
            if let Kind::Paste { folded, .. } = &mut mark.kind {
                *folded = !self.expand_new_pastes;
            }
        }
    }

    pub(super) fn has_paste(&self) -> bool {
        self.entries
            .iter()
            .any(|m| matches!(m.kind, Kind::Paste { .. }))
    }
}

/// Sparse display offsets. Attachment labels occupy no source characters.
/// They never overlap or share a target with folded pastes.
pub(in crate::tui) struct ProjectedFile {
    pub(in crate::tui) label: Range<usize>,
    pub(in crate::tui) source: usize,
    pub(in crate::tui) index: usize,
    pub(in crate::tui) right: usize,
}

pub(in crate::tui) struct Preview<'a> {
    pub(in crate::tui) chars: Cow<'a, [char]>,
    pub(super) cursor: usize,
    pub(in crate::tui) selected: Option<Range<usize>>,
    pub(in crate::tui) folds: Vec<(Range<usize>, Range<usize>)>,
    pub(in crate::tui) attachments: Vec<ProjectedFile>,
}

impl Preview<'_> {
    pub(in crate::tui) fn label_right(&self, offset: usize, forward: bool) -> usize {
        self.attachments
            .iter()
            .find(|file| file.label.start <= offset && offset <= file.label.end)
            .map_or(0, |file| {
                file.right
                    + usize::from(
                        offset == file.label.start || (!forward && offset < file.label.end),
                    )
            })
    }

    /// A folded annotation can cover several wrapped rows. Move across it
    /// in the requested direction instead of sticking to the nearest edge.
    pub(in crate::tui) fn source_offset(&self, offset: usize, forward: bool) -> usize {
        for file in self.attachments.iter().rev() {
            if offset >= file.label.start {
                return file.source + offset.saturating_sub(file.label.end);
            }
        }
        for (label, source) in self.folds.iter().rev() {
            if offset >= label.end {
                return offset - label.end + source.end;
            }
            if offset >= label.start {
                return if forward && offset > label.start {
                    source.end
                } else {
                    source.start
                };
            }
        }
        offset
    }
}

impl SteerDraft {
    pub(in crate::tui) fn queue_origin(&self) -> QueueOrigin {
        QueueOrigin {
            mergeable: false,
            editor: Some(
                self.marks
                    .queued_editor(&self.text, self.cursor, self.external),
            ),
        }
    }
}

impl Composer {
    /// Called only after rechecking the original editor owner. Do not
    /// reset the cursor, journal or references on a no-op save.
    pub(in crate::tui) fn accept_editor_text(&mut self, text: &str) -> Result<(), &'static str> {
        if self.chars.iter().copied().eq(text.chars()) {
            // A successful save is still input from the editor. As with
            // set_text, an identical replacement is no proof of typing.
            self.typed_goal = None;
            self.typed_context = None;
            self.copy_intent = None;
            return Ok(());
        }
        let marks = self.marks.edited(&self.text(), text)?;
        let external = self.edit.external_input;
        self.set_text(text);
        self.marks = marks;
        self.edit.external_input = external;
        Ok(())
    }

    pub(in crate::tui) fn queue_origin(&self, draft: &str) -> QueueOrigin {
        let same = self.chars.iter().copied().eq(draft.chars());
        QueueOrigin {
            mergeable: same && self.plain_queue_input(),
            editor: same.then(|| {
                let mut row =
                    self.marks
                        .queued_editor(draft, self.cursor, self.edit.external_input);
                row.marks.memory_only |= self.edit.private || self.rejected_setup;
                row.marks.no_queue_merge |= self.history_pos.is_some();
                row.warning = self.restored_steer.map(|warning| super::RestoredSteer {
                    painted: false,
                    ..warning
                });
                row
            }),
        }
    }

    pub(in crate::tui) fn restore_queued(&mut self, draft: &str, origin: QueueOrigin) {
        if !origin.current(draft) {
            return;
        }
        self.set_text(draft);
        if let Some(row) = origin.editor {
            self.cursor = row.cursor.min(self.chars.len());
            self.marks = row.marks;
            self.edit.external_input = row.external;
            self.restored_steer = row.warning;
        }
    }

    /// Escape and price review detach the Fast prefix as one local edit.
    /// Undo restores text and marks only. Approval belongs to the modal.
    pub(in crate::tui) fn cancel_fast_prefix(&mut self) {
        let cut = self
            .chars
            .iter()
            .position(|ch| ch.is_whitespace())
            .map_or(self.chars.len(), |end| end + 1);
        let cursor = self.cursor;
        let right = self.attachment_right();
        let external = self.edit.external_input;
        // A paste can include the token or separator itself. The ordinary
        // edit moves untouched marks but drops an intersected one, so keep
        // the portion of that paste that still belongs to the body.
        let tail = self.marks.entries.iter().find_map(|mark| {
            let Kind::Paste { lines, folded } = mark.kind else {
                return None;
            };
            (mark.span.start < cut && cut < mark.span.end).then(|| {
                let lines = lines - usize::from(self.chars[cut - 1] == '\n');
                (
                    mark.span.end - cut,
                    Kind::Paste { lines, folded },
                    self.marks.expand_new_pastes,
                )
            })
        });
        self.replace_token(0, cut, "");
        if let Some((end, kind, expanded)) = tail {
            self.marks.add(0..end, kind);
            self.marks.expand_new_pastes = expanded;
        }
        if cursor >= cut {
            self.cursor = cursor - cut;
            self.edit.selection.right = right;
        } else if cursor == 0 {
            self.edit.selection.right += right;
        }
        self.edit.external_input = external;
        self.typed_goal = None;
        self.typed_context = None;
        self.copy_intent = None;
        self.invalidate_steer();
    }

    fn local_origin(&self) -> bool {
        self.reference_origin()
            && !self.edit.private
            && !self.edit.external_input
            && self.restored_steer.is_none()
            && !self.marks.memory_only
            && !self.marks.native_command
            && self.selection().is_none()
    }
    fn plain_origin(&self) -> bool {
        self.local_origin() && !self.marks.no_queue_merge
    }

    pub(in crate::tui) fn projection_revision(&self) -> Weak<()> {
        Arc::downgrade(self.marks.projection.get_or_init(|| Arc::new(())))
    }

    pub(in crate::tui) fn paste_revision(&self) -> Option<Weak<()>> {
        (self.local_origin()
            && self.edit.selection.anchor.is_none()
            && !self.command_prefix()
            && self.marks.has_folded_paste())
        .then(|| self.projection_revision())
    }

    pub(in crate::tui) fn drag_revision(&self) -> Option<Weak<()>> {
        (self.chars.len() >= 2
            && self.chars.len() <= crate::tui::clipboard::MAX_BYTES
            && self.plain_queue_input()
            && self.edit.selection.anchor.is_none()
            && !self.command_prefix())
        .then(|| self.projection_revision())
    }

    /// A click changes presentation only. Preserve undo history, all
    /// restrictions and the user's global preference for later pastes.
    pub(in crate::tui) fn open_paste(&mut self, source: &Range<usize>) -> bool {
        let Some(Mark {
            kind: Kind::Paste { folded, .. },
            ..
        }) = self
            .marks
            .entries
            .iter_mut()
            .find(|mark| &mark.span == source)
        else {
            return false;
        };
        if !*folded {
            return false;
        }
        *folded = false;
        self.marks.invalidate_projection();
        true
    }
    pub(in crate::tui) fn plain_queue_input(&self) -> bool {
        self.plain_origin() && self.marks.entries.is_empty()
    }

    pub(in crate::tui) fn attachment_right(&self) -> usize {
        self.edit.selection.right
    }

    pub(super) fn before_attachments(&mut self) {
        self.edit.selection.right = self.marks.attachments.as_ref().map_or(0, |marks| {
            marks
                .points
                .iter()
                .filter(|point| point.at == self.cursor)
                .count()
        });
    }

    #[cfg(test)]
    pub(in crate::tui) fn has_staged_positions(&self) -> bool {
        self.marks.attachments.is_some()
    }

    /// Earlier plain filename tokens may remain in the draft when choosing
    /// another. A click cannot replace an existing mark or any protected text.
    pub(in crate::tui) fn path_pointer_origin(&self, start: usize) -> bool {
        self.plain_origin()
            && self.marks.entries.iter().all(|mark| {
                matches!(
                    mark.kind,
                    Kind::Worker(_)
                        | Kind::File {
                            included: false,
                            ..
                        }
                ) && (mark.span.end <= start || mark.span.start >= self.cursor)
            })
    }

    pub(in crate::tui) fn insert_paste(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let start = self.selection().map_or(self.cursor, |span| span.start);
        let mixed = !self.chars.is_empty() && !self.command_prefix();
        self.insert_str(text);
        self.marks.no_queue_merge = true;
        self.marks.mixed_path |= mixed;
        let lines = text.split('\n').count();
        // OpenCode measures this threshold in UTF-16 units. Keep the
        // label, source range and every caret in Rust character offsets.
        if lines >= 3 || text.encode_utf16().count() > 150 {
            self.marks.add(
                start..self.cursor,
                Kind::Paste {
                    lines,
                    folded: !self.marks.expand_new_pastes,
                },
            );
        }
    }

    /// A second paste at the exact trailing edge reveals just this block.
    /// Keep the mark for undo, whitespace preservation and command guards.
    pub(in crate::tui) fn reveal_matching_paste(&mut self, text: &str) -> bool {
        if self.edit.selection.anchor.is_some()
            || self.history_pos.is_some()
            || self.command_prefix()
        {
            return false;
        }
        let Some(Mark {
            span,
            kind: Kind::Paste { folded, .. },
        }) = self
            .marks
            .entries
            .iter_mut()
            .find(|m| m.span.end == self.cursor)
        else {
            return false;
        };
        if !*folded
            || !self
                .chars
                .get(span.clone())
                .is_some_and(|chars| chars.iter().copied().eq(text.chars()))
        {
            return false;
        }
        *folded = false;
        self.marks.invalidate_projection();
        true
    }

    /// An @ inside a file must not silently become a skill when the draft
    /// runs out of mark slots. Replacing another mark frees its slot.
    pub(in crate::tui) fn check_file_mark(
        &self,
        text: &str,
        replace: Range<usize>,
    ) -> Result<(), &'static str> {
        if self.marks.entries.len() >= MAX_MARKS
            && text.contains('@')
            && !self
                .marks
                .entries
                .iter()
                .any(|m| m.span.start < replace.end && replace.start < m.span.end)
        {
            return Err("This draft has 64 reference or paste markers. Remove one before inserting this reference.");
        }
        Ok(())
    }

    pub(in crate::tui) fn note_file(&mut self, start: usize, label: &str, included: bool) {
        self.marks.memory_only |= included;
        if !self.command_prefix() {
            self.add_file_mark(start, label, included);
        }
    }

    pub(in crate::tui) fn insert_worker_name(
        &mut self,
        start: usize,
        name: &str,
    ) -> Result<(), &'static str> {
        let label = format!("@{name}");
        self.check_file_mark(&label, start..self.cursor)?;
        self.replace_token(start, self.cursor, &format!("{label} "));
        self.marks
            .add(start..self.cursor - 1, Kind::Worker(label.into()));
        Ok(())
    }

    fn add_file_mark(&mut self, start: usize, label: &str, included: bool) {
        // Labels are from the guarded picker. Never infer file context from
        // pasted placeholders or copied reference text in a different chat.
        if label.len() > 2100 || label.chars().any(char::is_control) {
            return;
        }
        let end = self.cursor.saturating_sub(if included { 2 } else { 1 });
        self.marks.add(
            start..end,
            Kind::File {
                label: label.into(),
                included,
            },
        );
    }

    pub(in crate::tui) fn skill_completion_available(&self, span: Range<usize>) -> bool {
        self.selection().is_none()
            && !self.command_prefix()
            && !self
                .marks
                .entries
                .iter()
                .any(|mark| mark.span.start < span.end && span.start < mark.span.end)
    }

    fn command_prefix(&self) -> bool {
        matches!(
            self.chars.iter().find(|c| !c.is_whitespace()),
            Some('/' | '!')
        )
    }

    fn bounded_marks(&self) -> impl DoubleEndedIterator<Item = &Mark> {
        self.marks.entries.iter().filter(|m| {
            // Completing or editing a longer filename must not leave a
            // stale reference pointing into the middle of a token.
            m.span.start < m.span.end
                && m.span.end <= self.chars.len()
                && (m.span.start == 0 || self.chars[m.span.start - 1].is_whitespace())
                && self.chars.get(m.span.end).is_none_or(|c| c.is_whitespace())
        })
    }

    fn files(&self) -> impl DoubleEndedIterator<Item = &Mark> {
        self.bounded_marks()
            .filter(|m| matches!(m.kind, Kind::File { .. }))
    }

    /// The surrounding whitespace check is shared with the context hint.
    /// A review excerpt also owns a file mark, but its body stays ordinary
    /// editable text. Never guess from a typed or pasted path.
    fn atomic_file(&self, offset: usize) -> Option<&Range<usize>> {
        let mark = self
            .bounded_marks()
            .find(|m| m.span.start < offset && offset <= m.span.end)?;
        let label = match &mark.kind {
            Kind::File {
                label,
                included: false,
            }
            | Kind::Worker(label) => label,
            _ => return None,
        };
        if self.command_prefix()
            || !self.chars[mark.span.clone()]
                .iter()
                .copied()
                .eq(label.chars())
            || !label.is_ascii() && !self.whole_graphemes(&mark.span)
        {
            return None;
        }
        Some(&mark.span)
    }

    pub(super) fn at_file_end(&self) -> bool {
        self.atomic_file(self.cursor)
            .is_some_and(|span| self.cursor == span.end)
    }

    pub(super) fn file_edge(&self, offset: usize, forward: bool) -> usize {
        match self.atomic_file(offset) {
            Some(span) if offset < span.end => {
                if forward {
                    span.end
                } else {
                    span.start
                }
            }
            _ => offset,
        }
    }

    fn preview(&self, fold: bool) -> Preview<'_> {
        let mut preview = Preview {
            chars: Cow::Borrowed(&self.chars),
            cursor: self.cursor,
            selected: self.selection(),
            folds: Vec::new(),
            attachments: Vec::new(),
        };
        if !fold || !self.marks.has_folded_paste() || self.command_prefix() {
            return preview;
        }
        let mut chars = Vec::new();
        let mut start = 0;
        for mark in &self.marks.entries {
            let Kind::Paste {
                lines,
                folded: true,
            } = mark.kind
            else {
                continue;
            };
            let span = &mark.span;
            let inside = |offset| offset > span.start && offset < span.end;
            if inside(self.cursor) || self.edit.selection.anchor.is_some_and(inside) {
                continue;
            }
            chars.extend_from_slice(&self.chars[start..span.start]);
            let label = paste_label(lines, span.len());
            let label_span = chars.len()..chars.len() + label.len();
            let map = |offset: &mut usize| {
                if *offset >= label_span.start + span.len() {
                    *offset = *offset - span.len() + label.len();
                }
            };
            map(&mut preview.cursor);
            if let Some(selected) = &mut preview.selected {
                map(&mut selected.start);
                map(&mut selected.end);
            }
            preview.folds.push((label_span, span.clone()));
            chars.extend(label.chars());
            start = span.end;
        }
        chars.extend_from_slice(&self.chars[start..]);
        preview.chars = Cow::Owned(chars);
        preview
    }
}

impl AppState {
    // A visible draft can be explicitly opened by leader, including ordinary
    // pasted prose or a startup prompt. A slash command must itself be local
    // input. Never export hidden ranges, recalled or memory-only material.
    pub(in crate::tui) fn can_edit_externally(&self, slash: bool) -> bool {
        let draft = &self.composer;
        draft.reference_origin()
            && !draft.edit.private
            && draft.restored_steer.is_none()
            && !draft.marks.memory_only
            && !draft.marks.native_command
            && (!self.view.paste_summary || !draft.marks.has_folded_paste())
            && draft.edit.selection.anchor.is_none()
            && draft.edit.selected_file.is_none()
            && !(draft.marks.no_queue_merge && draft.command_prefix())
            && (!slash || draft.plain_queue_input())
    }

    /// A file label is virtual. Its batch identity, not its screen
    /// position or filename, binds an append while the terminal reflows.
    pub(in crate::tui) fn paste_prompt(&mut self, text: &str, original: bool) {
        if text.is_empty() {
            return;
        }
        let draft = &mut self.composer;
        let start = draft.cursor;
        let batch = self.pending_files.batch_id();
        let owner = self.session_id.filter(|session| {
            original
                && draft.directly_typed_prefix()
                && draft.plain_queue_input()
                && draft.edit.selected_file.is_none()
                && !draft.command_prefix()
                && draft.chars.iter().any(|c| !c.is_whitespace())
                && draft.marks.attachments.as_ref().is_none_or(|marks| {
                    marks.session == *session
                        && marks.batch == batch
                        && marks.points.len() == self.pending_files.iter().len()
                })
        });
        draft.insert_paste(text);
        draft.marks.mixed_path |= !original;
        if let Some(session) = owner {
            draft.note_path_paste(start, session, batch);
        }
    }

    /// Called only by the two successful local append paths. A command
    /// consumes its own text, so those labels precede the next typed draft.
    pub(in crate::tui) fn staged_append(&mut self, session: Uuid, previous: Uuid, command: bool) {
        let old = self.composer.marks.attachments.take();
        if command {
            self.composer.clear();
        }
        self.composer.finish_typing();
        self.composer.marks.invalidate_projection();
        let batch = self.pending_files.batch_id();
        let count = self.pending_files.iter().len();
        if self.session_id != Some(session)
            || batch.is_nil()
            || batch == previous
            || count == 0
            || !self.composer.plain_queue_input()
            || self.composer.command_prefix()
        {
            return;
        }
        let mut points = if count == 1 {
            Vec::new()
        } else if let Some(mut old) = old.filter(|old| {
            old.session == session && old.batch == previous && old.points.len() + 1 == count
        }) {
            if command {
                for point in &mut old.points {
                    point.at = 0;
                }
            }
            old.points
        } else {
            return;
        };
        let at = self.composer.cursor;
        let pivot = boundary(&points, at, self.composer.attachment_right());
        points.insert(
            pivot,
            Anchor {
                at,
                index: count - 1,
            },
        );
        self.composer.marks.attachments = Some(Box::new(Anchors {
            session,
            batch,
            points,
            show_empty: !command,
        }));
    }

    fn staged_positions(&self, width: usize) -> Option<&[Anchor]> {
        let marks = self.composer.marks.attachments.as_ref()?;
        (width >= 12
            && self.session_id == Some(marks.session)
            && marks.batch == self.pending_files.batch_id()
            && self.pending_files.iter().len() == marks.points.len()
            && self.tab_idle()
            && self.worker_parent.is_none()
            && !self.view.image_previews
            && self.overlay.is_none()
            && (marks.show_empty || !self.composer.is_empty())
            && self.composer.plain_queue_input()
            && !self.composer.command_prefix()
            && self
                .composer
                .valid_anchors(&marks.points.iter().map(|p| p.at).collect::<Vec<_>>()))
        .then_some(&marks.points)
    }

    pub(in crate::tui) fn inline_attachments(&self, width: usize) -> bool {
        self.staged_positions(width).is_some()
    }

    pub(super) fn project_attachments(&self, width: usize, preview: &mut Preview<'_>) {
        let Some(positions) = self.staged_positions(width) else {
            return;
        };
        // Keep ordinal and provider part order independent of caret order.
        let kinds: Vec<_> = self.file_labels().map(|(kind, _)| kind).collect();
        let caret = boundary(
            positions,
            self.composer.cursor,
            self.composer.attachment_right(),
        );
        let mut chars = Vec::with_capacity(preview.chars.len() + positions.len() * 12);
        let mut prev = 0;
        for (slot, &Anchor { at, index }) in positions.iter().enumerate() {
            chars.extend_from_slice(&preview.chars[prev..at]);
            let start = chars.len();
            let kind = match kinds[index] {
                "image" => "Image",
                "PDF" => "PDF",
                "audio" => "Audio",
                "video" => "Video",
                _ => "File",
            };
            chars.extend(format!("[{kind} {}]", index + 1).chars());
            if slot < caret {
                preview.cursor += chars.len() - start;
            }
            preview.attachments.push(ProjectedFile {
                label: start..chars.len(),
                source: at,
                index,
                right: positions.partition_point(|p| p.at <= at) - slot - 1,
            });
            prev = at;
        }
        chars.extend_from_slice(&preview.chars[prev..]);
        preview.chars = Cow::Owned(chars);
    }

    pub(in crate::tui) fn adjacent_attachment(&self, forward: bool) -> Option<usize> {
        let points = self.staged_positions(self.composer_width)?;
        let pivot = boundary(
            points,
            self.composer.cursor,
            self.composer.attachment_right(),
        );
        let item = points.get(if forward {
            pivot
        } else {
            pivot.checked_sub(1)?
        })?;
        (item.at == self.composer.cursor).then_some(item.index)
    }

    pub(in crate::tui) fn selected_attachment(&self) -> Option<usize> {
        let selected = self.composer.edit.selected_file.as_ref()?;
        (selected.width == self.composer_width
            && !self.directory_blurred
            && selected.epoch == self.transcript_epoch
            && selected
                .revision
                .ptr_eq(&self.composer.projection_revision())
            && [false, true]
                .into_iter()
                .any(|forward| self.adjacent_attachment(forward) == Some(selected.index)))
        .then_some(selected.index)
    }

    /// Point to one edge of a verified label. Selecting a file never
    /// makes its name, label or body available as selected text.
    pub(in crate::tui) fn point_at_label(&mut self, index: usize, after: bool, select: bool) {
        let Some(points) = self.staged_positions(self.composer_width) else {
            return;
        };
        let Some(slot) = points.iter().position(|p| p.index == index) else {
            return;
        };
        let at = points[slot].at;
        let right = points.partition_point(|p| p.at <= at) - slot - usize::from(after);
        self.composer.point_at_attachment(at, (at, right));
        if select {
            self.composer.edit.selected_file = Some(Box::new(SelectedFile {
                index,
                width: self.composer_width,
                epoch: self.transcript_epoch,
                revision: self.composer.projection_revision(),
            }));
        }
    }

    pub(in crate::tui) fn review_file_index(&self, forward: bool) -> Option<usize> {
        self.selected_attachment()
            .or_else(|| self.adjacent_attachment(forward))
    }

    pub(in crate::tui) fn review_adjacent_attachment(&self, forward: bool) -> Option<Vec<Effect>> {
        let index = self.review_file_index(forward)?;
        Some(vec![Effect::Media {
            session: self.session_id?,
            action: MediaAction::ReviewStaged {
                index,
                batch: self.pending_files.batch_id(),
                forward,
            },
        }])
    }

    fn folded_paste_edge(&self, forward: bool) -> Option<usize> {
        let composer = &self.composer;
        if composer.selection().is_some()
            || !self.view.paste_summary
            || self.user_shell != UserShell::Off
        {
            return None;
        }
        // Check the sparse journal first. A character movement away
        // from the label must not construct a second copy of the draft.
        let adjacent =
            |span: &Range<usize>| composer.cursor == if forward { span.start } else { span.end };
        if !composer.marks.entries.iter().any(|mark| {
            matches!(mark.kind, Kind::Paste { folded: true, .. }) && adjacent(&mark.span)
        }) {
            return None;
        }
        // Use the same projection as rendering. Commands, opened ranges
        // and partial selections can suppress one or all paste labels.
        let draft = self.projected_draft();
        let (_, source) = draft.folds.iter().find(|(_, span)| adjacent(span))?;
        composer
            .valid_anchors(&[source.start, source.end])
            .then_some(if forward { source.end } else { source.start })
    }

    pub(in crate::tui) fn move_prompt(&mut self, forward: bool, word: bool, extend: bool) {
        if !word && !extend {
            if let Some(edge) = self.folded_paste_edge(forward) {
                self.composer.place(edge, false);
                return;
            }
        }
        self.move_across_files(forward, word, extend);
    }

    pub(in crate::tui) fn move_across_files(&mut self, forward: bool, word: bool, extend: bool) {
        if !word {
            let selection = self.selected_attachment();
            if let Some(index) = selection.filter(|_| !extend) {
                self.point_at_label(index, forward, false);
                return;
            }
            if let Some(index) = self.adjacent_attachment(forward) {
                self.point_at_label(index, forward, extend && selection != Some(index));
                return;
            }
        }
        let active = self.inline_attachments(self.composer_width);
        self.composer.horizontal(forward, word, extend);
        if active && forward {
            self.composer.before_attachments();
        }
    }

    pub(in crate::tui) fn note_workspace_path(&mut self, start: usize, path: &str) {
        if self.has_fast_prefix() && path.contains('@') {
            self.composer.add_file_mark(start, path, false);
        } else {
            self.composer.note_file(start, path, false);
        }
    }

    pub(in crate::tui) fn projected_draft(&self) -> Preview<'_> {
        self.composer
            .preview(self.view.paste_summary && self.user_shell == UserShell::Off)
    }

    #[cfg(test)]
    fn composer_preview(&self) -> (Cow<'_, [char]>, usize) {
        let preview = self.projected_draft();
        (preview.chars, preview.cursor)
    }

    pub(in crate::tui) fn editor_in_prompt(&self) -> Option<&crate::tui::editor_context::Context> {
        self.current_editor()
            .filter(|_| !self.composer.command_prefix())
    }

    pub(in crate::tui) fn context_hint(&self) -> Option<String> {
        self.context_hint_for(usize::MAX)
    }

    pub(in crate::tui) fn context_hint_for(&self, width: usize) -> Option<String> {
        use ratatui::text::Span;

        if self.user_shell != UserShell::Off || self.composer.command_prefix() {
            return None;
        }
        let composer = &self.composer;
        let mut hints = Vec::new();
        // Never clip a key into a different accelerator. Keep the source
        // label and folded status even if their shortcuts will not fit.
        let remaining = |hints: &[String]| {
            width.saturating_sub(hints.iter().map(|s| Span::raw(s).width() + 3).sum())
        };
        if self.view.file_context {
            if let Some(selection) = self.current_editor() {
                hints.push(selection.hint(self));
            }
            let selected = composer
                .files()
                .rfind(|m| m.span.start <= composer.cursor)
                .or_else(|| composer.files().next_back());
            if let Some(Mark {
                kind: Kind::File { label, included },
                ..
            }) = selected
            {
                let status = if *included {
                    "Included lines"
                } else {
                    "Path only"
                };
                let mut file = format!("{status} · {label}");
                if let Some(key) = self.fixed_leader_hint("g") {
                    if Span::raw(&file).width() + 3 + Span::raw(&key).width() <= remaining(&hints) {
                        file.push_str(&format!(" · {key}"));
                    }
                }
                hints.push(file);
            }
        }
        if self.view.paste_summary && composer.marks.has_paste() {
            let (action, status) = if composer.marks.has_folded_paste() {
                ("show", "Folded paste")
            } else {
                ("fold", "Expanded paste")
            };
            let hint = self
                .fixed_leader_hint("v")
                .map(|key| format!("{key} {action} paste"))
                .filter(|label| Span::raw(label).width() <= remaining(&hints));
            if let Some(label) = hint {
                hints.push(label);
            } else if hints.is_empty() || status.len() <= remaining(&hints) {
                hints.push(status.to_owned());
            }
        }
        (!hints.is_empty()).then(|| hints.join("   "))
    }

    pub(in crate::tui) fn toggle_pastes(&mut self) {
        self.suppress_repeat = true;
        if !self.view.paste_summary {
            self.push_notice(
                NoticeKind::Info,
                "Paste summary is off. Press F3 to enable it.",
            );
        } else if self.composer.marks.has_paste() && !self.composer.command_prefix() {
            self.composer.marks.toggle_pastes();
        } else {
            self.push_notice(NoticeKind::Info, "No long pastes in this draft.");
        }
    }

    pub(in crate::tui) fn jump_file_reference(&mut self) {
        self.suppress_repeat = true;
        if !self.view.file_context {
            self.push_notice(
                NoticeKind::Info,
                "File context is off. Press F3 to enable it.",
            );
            return;
        }
        let composer = &mut self.composer;
        let start = composer
            .files()
            .rfind(|m| m.span.start < composer.cursor)
            .or_else(|| composer.files().next_back())
            .map(|m| m.span.start);
        if let Some(cursor) = start.filter(|_| !composer.command_prefix()) {
            composer.place(cursor, false);
        } else {
            self.push_notice(
                NoticeKind::Info,
                "Choose an @file or review a range with @file#1-10.",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(state: &AppState) -> (String, usize) {
        let (chars, cursor) = state.composer_preview();
        assert!(cursor <= chars.len());
        (chars.iter().collect(), cursor)
    }

    #[test]
    fn file_skill_collisions_only_occupy_unchanged_selections_after_edit_and_undo() {
        let mut state = AppState::new(".");
        state.composer.set_text(" \u{3000}λ @pair");
        state.insert_workspace_file("pair", 0, 4, "@pair-alpha");
        let marked = state.composer.clone();
        for (start, end, replacement) in [
            (4, 5, "@"),
            (6, 12, "-other"),
            (15, 15, "-beta"),
            (3, 4, "x"),
        ] {
            let mut composer = marked.clone();
            composer.replace_token(start, end, replacement);
            assert!(composer
                .clone()
                .take_submission()
                .unwrap()
                .occupied
                .is_empty());
            composer.undo_edit(false);
            let original = composer.take_submission().unwrap();
            assert_eq!(original.text, "λ @pair-alpha");
            assert_eq!(original.occupied.len(), 1);
            assert_eq!(&original.text[original.occupied[0].clone()], "@pair-alpha");
        }
        // Pasted text can contain literal mentions. Preserve its whitespace
        // and don't turn the presentation-only paste mark into a file.
        state.composer.insert_paste("\n@typed\n\n");
        let submitted = state.composer.take_submission().unwrap();
        assert_eq!(submitted.text, " \u{3000}λ @pair-alpha \n@typed\n\n");
        assert_eq!(submitted.occupied.len(), 1);
        assert_eq!(
            &submitted.text[submitted.occupied[0].clone()],
            "@pair-alpha"
        );
    }

    #[test]
    fn file_skill_collisions_reject_overflow_before_insertion_and_can_recover() {
        let mut state = AppState::new(".");
        for _ in 0..MAX_MARKS {
            let start = state.composer.cursor();
            state.composer.insert_str("@a");
            state.insert_workspace_file("a", 0, start, "@alpha");
        }
        let start = state.composer.cursor();
        state.composer.insert_str("@b");
        let before = state.composer.text();
        state.insert_workspace_file("b", 0, start, "文 @beta");
        assert_eq!(state.composer.text(), before);
        assert!(state
            .composer
            .check_file_mark("doc\n@beta", start..start)
            .is_err());
        assert!(state
            .composer
            .check_file_mark("readme", start..start)
            .is_ok());
        assert!(state.composer.check_file_mark("@beta", 0..2).is_ok());
        state.composer.replace_token(0, 7, "");
        state.composer.end();
        state.insert_workspace_file("b", 0, start - 7, "文 @beta");
        let submitted = state.composer.take_submission().unwrap();
        assert_eq!(submitted.occupied.len(), MAX_MARKS);
        assert_eq!(
            &submitted.text[submitted.occupied.last().unwrap().clone()],
            "文 @beta"
        );
    }

    #[test]
    fn repeating_an_exact_fold_reveals_only_that_block_and_keeps_the_original_edit() {
        let mut state = AppState::new(".");
        let long = "λ".repeat(151);
        let block = "界 🦀\r\nx\tb\r끝  \n";
        let normalized = "界 🦀\nx    b\n끝  \n";
        state.handle_paste(&long);
        state.composer.insert_str(" — ");
        state.handle_paste(block);
        let original = format!("{long} — {normalized}");
        let first = "[Pasted 151 chars] — ";
        assert_eq!(preview(&state).0, format!("{first}[Pasted 4 lines]"));
        let saved_cursor = state.composer.cursor();
        state.handle_paste(normalized);
        assert_eq!(state.composer.text(), original);
        assert_eq!(state.composer.cursor(), saved_cursor);
        let shown = format!("{first}{normalized}");
        assert_eq!(preview(&state), (shown.clone(), shown.chars().count()));
        assert!(state.context_hint().unwrap().contains("show paste"));
        state.composer.undo_edit(false);
        assert_eq!(state.composer.text(), format!("{long} — "));
        state.composer.undo_edit(true);
        assert_eq!(preview(&state).0, shown);
        state.toggle_pastes();
        assert_eq!(preview(&state).0, original);
        state.toggle_pastes();
        assert_eq!(preview(&state).0, format!("{first}[Pasted 4 lines]"));
        state.handle_paste(block);
        assert_eq!(
            state.composer.take_prompt().as_deref(),
            Some(original.as_str())
        );
    }

    #[test]
    fn copy_of_a_visible_paste_is_an_edit_and_toggle_still_folds_revealed_blocks() {
        let mut state = AppState::new(".");
        let repeated = "  heading\nmiddle\nend ";
        state.handle_paste(repeated);
        state.handle_paste(repeated);
        assert_eq!(preview(&state).0, repeated);
        assert!(state.context_hint().unwrap().contains("fold paste"));
        assert!(!state.composer.copy_origin());
        state.toggle_pastes();
        assert_eq!(preview(&state).0, "[Pasted 3 lines]");
        state.handle_paste(repeated);
        state.handle_paste(repeated);
        assert_eq!(state.composer.text(), repeated.repeat(2));
        assert_eq!(preview(&state).0, format!("{repeated}[Pasted 3 lines]"));
        state.toggle_pastes();
        state.handle_paste(repeated);
        assert_eq!(preview(&state).0, repeated.repeat(3));
        assert_eq!(state.composer.take_prompt().unwrap(), repeated.repeat(3));
    }

    #[test]
    fn paste_repeat_does_not_guess_from_labels_history_or_similar_text() {
        let mut state = AppState::new(".");
        let block = "a\nb\nc";
        for prefix in ["!", "/edit ", "  /cmd "] {
            state.composer.set_text(prefix);
            state.handle_paste(block);
            state.handle_paste(block);
            assert_eq!(preview(&state).0, format!("{prefix}{block}{block}"));
        }
        state.composer.clear();
        state.user_shell = UserShell::Editing;
        state.handle_paste(block);
        state.handle_paste(block);
        assert_eq!(preview(&state).0, block.repeat(2));
        state.user_shell = UserShell::Off;
        state.composer.clear();
        state.view.paste_summary = false;
        state.handle_paste(block);
        state.handle_paste(block);
        assert_eq!(preview(&state).0, block.repeat(2));
        state.view.paste_summary = true;
        state.composer.set_text("[Pasted 3 lines]");
        state.handle_paste(block);
        state.handle_paste(&format!("{block} "));
        assert_eq!(
            state.composer.text(),
            format!("[Pasted 3 lines]{block}{block} ")
        );
        state.composer.clear();
        state.handle_paste(block);
        state.composer.insert_char(' ');
        state.handle_paste(block);
        assert_eq!(state.composer.text(), format!("{block} {block}"));
        state.composer.take_prompt().unwrap();
        assert!(state.composer.history_prev());
        state.handle_paste(block);
        assert_eq!(state.composer.text(), format!("{block} {block}{block}"));
    }

    #[test]
    fn paste_repeat_preserves_selection_replacement_and_requires_a_current_untouched_mark() {
        let mut state = AppState::new(".");
        let block = "a\nb\nc";
        state.handle_paste(block);
        state.composer.select_all();
        state.handle_paste(block);
        assert!(state.composer.selection().is_none());
        assert_eq!(preview(&state).0, "[Pasted 3 lines]");
        state.composer.replace_token(1, 2, "\n");
        state.composer.place(block.len(), false);
        assert_eq!(preview(&state).0, block);
        state.handle_paste(block);
        assert_eq!(state.composer.text(), block.repeat(2));
        state.composer.move_left();
        let cursor = state.composer.cursor();
        state.handle_paste(block);
        let mut expected = block.repeat(2);
        expected.insert_str(cursor, block);
        assert_eq!(state.composer.text(), expected);
    }

    #[test]
    fn unicode_paste_folds_use_utf16_only_at_the_threshold() {
        for (text, expected) in [
            ("λ".repeat(150), None),
            ("λ".repeat(151), Some("[Pasted 151 chars]")),
            ("🌊".repeat(75), None),
            ("🌊".repeat(76), Some("[Pasted 76 chars]")),
            (format!("{}東", "🌊".repeat(75)), Some("[Pasted 76 chars]")),
            (format!("{}𐐀", "a".repeat(148)), None),
            (format!("{}𐐀", "a".repeat(149)), Some("[Pasted 150 chars]")),
            (format!("{}\n🦀", "a".repeat(148)), Some("[Pasted 2 lines]")),
        ] {
            let mut state = AppState::new(".");
            state.handle_paste(&text);
            let view = expected.unwrap_or(&text);
            assert_eq!(preview(&state), (view.to_string(), view.chars().count()));
            assert_eq!(state.composer.cursor(), text.chars().count());
            assert_eq!(
                state.projected_draft().folds.len(),
                usize::from(expected.is_some())
            );
            assert!(!state.composer.plain_queue_input());
            assert_eq!(state.composer.take_prompt().as_deref(), Some(text.as_str()));
        }
    }

    #[test]
    fn unicode_paste_folds_preserve_selection_graphemes_visible_commands_and_expansion() {
        let mut state = AppState::new(".");
        let text = format!("{}👩‍💻", "🌊".repeat(73));
        assert_eq!(text.encode_utf16().count(), 151);
        assert_eq!(text.chars().count(), 76);
        let original = "start TARGET tail";
        let replaced = format!("start {text} tail");
        let label = "[Pasted 76 chars]";
        state.composer.set_text(original);
        state.composer.select_drag(6..12, false);
        state.handle_paste(&text);
        assert_eq!(state.composer.text(), replaced);
        assert_eq!(
            preview(&state),
            (format!("start {label} tail"), 6 + label.len())
        );
        assert_eq!(state.projected_draft().folds, [(6..6 + label.len(), 6..82)]);
        state.composer.undo_edit(false);
        assert_eq!(state.composer.text(), original);
        assert_eq!(state.composer.selection(), Some(6..12));
        state.composer.undo_edit(true);
        assert_eq!(state.composer.text(), replaced);
        state.move_prompt(false, false, false);
        assert_eq!(state.composer.cursor(), 6);
        state.move_prompt(true, false, false);
        assert_eq!(state.composer.cursor(), 82);
        state.move_prompt(false, false, true);
        assert_eq!(state.composer.selection(), Some(79..82));
        assert_eq!(preview(&state).0, replaced);
        state.move_prompt(true, false, false);
        state.handle_paste(&text);
        assert_eq!(state.composer.text(), replaced);
        assert_eq!(preview(&state).0, replaced);
        for prefix in ["/editor ", "!", "  /fast "] {
            state.composer.clear();
            let command = format!("{prefix}{text}");
            state.handle_paste(&command);
            assert_eq!(preview(&state).0, command);
            assert!(!state.can_edit_externally(true));
        }
        state.composer.clear();
        state.view.paste_summary = false;
        state.handle_paste(&text);
        assert_eq!(preview(&state).0, text);
        assert_eq!(state.composer.take_prompt().as_deref(), Some(text.as_str()));
    }

    #[test]
    fn folded_pastes_track_unicode_edits_and_reveal_the_cursor_without_mutating_input() {
        let mut state = AppState::new(".");
        state.composer.set_text("λ ");
        let long = "界".repeat(151);
        state.handle_paste(&long);
        state.composer.insert_str(" 🙂 ");
        state.handle_paste("x\ny\nz");
        let original = format!("λ {long} 🙂 x\ny\nz");
        let folded = "λ [Pasted 151 chars] 🙂 [Pasted 3 lines]";
        assert_eq!(preview(&state), (folded.to_owned(), folded.chars().count()));
        state.composer.move_left();
        assert_eq!(preview(&state).0, "λ [Pasted 151 chars] 🙂 x\ny\nz");
        assert_eq!(state.composer.text(), original);
        state.composer.insert_char('b');
        state.composer.end();
        assert_eq!(preview(&state).0, "λ [Pasted 151 chars] 🙂 x\ny\nbz");
        state.composer.replace_token(0, 2, "hi ");
        assert_eq!(
            preview(&state),
            ("hi [Pasted 151 chars] 🙂 x\ny\nbz".into(), 3)
        );
        state.composer.move_right();
        assert_eq!(preview(&state).0, state.composer.text());
        state.composer.delete();
        assert_eq!(state.context_hint(), None);
        assert_eq!(
            state.composer.take_prompt(),
            Some(format!("hi {} 🙂 x\ny\nbz", "界".repeat(150)))
        );
    }

    #[test]
    fn folds_are_draft_local_and_never_hide_commands_or_expand_literal_labels() {
        let mut state = AppState::new(".");
        state.composer.set_text("[Pasted 3 lines]");
        assert_eq!(
            state.composer.take_prompt().as_deref(),
            Some("[Pasted 3 lines]")
        );
        state.handle_paste("line\r\n2\t\x1b\n3");
        assert_eq!(state.composer.text(), "line\n2    \n3");
        assert!(state.composer.history_prev());
        assert!(state.context_hint().is_none());
        assert!(state.composer.history_next());
        assert_eq!(preview(&state).0, "[Pasted 3 lines]");
        state.view.paste_summary = false;
        assert_eq!(preview(&state).0, state.composer.text());
        state.view.paste_summary = true;
        assert_eq!(
            state.composer.take_prompt().as_deref(),
            Some("line\n2    \n3")
        );
        for prefix in ["!", "/local ", "   /command "] {
            state.composer.clear();
            state.handle_paste(&format!("{prefix}a\nb\nc"));
            assert_eq!(preview(&state).0, state.composer.text());
            assert!(state.context_hint().is_none());
        }
        state.composer.clear();
        state.user_shell = UserShell::Editing;
        state.handle_paste("a\nb\nc");
        assert_eq!(preview(&state).0, "a\nb\nc");
        state.user_shell = UserShell::Off;
        assert_eq!(preview(&state).0, "a\nb\nc");
        state.composer.clear();
        state.handle_paste(&"界".repeat(150));
        assert!(state.context_hint().is_none());
    }

    #[test]
    fn path_labels_follow_only_accepted_unchanged_references_and_never_stage_content() {
        let mut state = AppState::new(".");
        state.composer.set_text("λ @foo");
        state.insert_workspace_file("foo", 0, 2, "foo.rs");
        assert_eq!(state.composer.text(), "λ foo.rs ");
        state.composer.insert_str("@bar");
        state.insert_workspace_file("bar", 0, 9, "bar.rs");
        assert!(state.context_hint().unwrap().contains("Path only · bar.rs"));
        state.jump_file_reference();
        assert_eq!(state.composer.cursor(), 9);
        state.jump_file_reference();
        assert_eq!(state.composer.cursor(), 2);
        state.composer.insert_char('x');
        assert!(!state.context_hint().unwrap().contains("foo.rs"));
        state.view.file_context = false;
        assert!(state.context_hint().is_none());
        let cursor = state.composer.cursor();
        state.jump_file_reference();
        assert_eq!(state.composer.cursor(), cursor);
        assert!(!state.has_files());
        assert_eq!(
            state.composer.take_prompt().as_deref(),
            Some("λ xfoo.rs bar.rs")
        );
        state.composer.set_text("foo.rs bar.rs");
        state.view.file_context = true;
        assert!(state.context_hint().is_none());
    }
}
