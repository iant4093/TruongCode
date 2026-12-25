//! Draft-local character ranges. The composer always owns the full input.
//! Only the renderer gets abbreviated text, never the runner or editor.
use std::{borrow::Cow, fmt, ops::Range};

use super::{AppState, Composer, NoticeKind, UserShell};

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
}

#[derive(Clone)]
struct Mark {
    span: Range<usize>,
    kind: Kind,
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
    entries: Vec<Mark>,
    expand_new_pastes: bool,
}

impl fmt::Debug for Marks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Marks")
            .field("count", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl Marks {
    fn add(&mut self, span: Range<usize>, kind: Kind) {
        // A cap controls presentation metadata, never the payload.
        if self.entries.len() >= 64 || span.is_empty() {
            return;
        }
        let at = self.entries.partition_point(|m| m.span.start < span.start);
        self.entries.insert(at, Mark { span, kind });
    }

    /// Move untouched ranges with edits. Reveal a range as soon as its text
    /// changes, and forget file labels whose original selection was edited.
    pub(super) fn edit(&mut self, span: Range<usize>, inserted: usize) {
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
    }

    fn has_folded_paste(&self) -> bool {
        self.entries
            .iter()
            .any(|m| matches!(m.kind, Kind::Paste { folded: true, .. }))
    }

    fn toggle_pastes(&mut self) {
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

/// Only folded paste labels differ from the source. Keep the map sparse
/// even when the user pastes a full 64 KiB selection.
pub(in crate::tui) struct Preview<'a> {
    pub(in crate::tui) chars: Cow<'a, [char]>,
    pub(super) cursor: usize,
    pub(in crate::tui) selected: Option<Range<usize>>,
    folds: Vec<(Range<usize>, Range<usize>)>,
}

impl Preview<'_> {
    /// A folded annotation can cover several wrapped rows. Move across it
    /// in the requested direction instead of sticking to the nearest edge.
    pub(super) fn source_offset(&self, offset: usize, forward: bool) -> usize {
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

impl Composer {
    fn plain_origin(&self) -> bool {
        self.reference_origin()
            && !self.edit.private
            && !self.edit.external_input
            && self.restored_steer.is_none()
            && !self.marks.memory_only
            && !self.marks.native_command
            && !self.marks.no_queue_merge
            && self.selection().is_none()
    }
    pub(in crate::tui) fn plain_queue_input(&self) -> bool {
        self.plain_origin() && self.marks.entries.is_empty()
    }

    /// Earlier plain filename tokens may remain in the draft when choosing
    /// another. A click cannot replace an existing mark or any protected text.
    pub(in crate::tui) fn path_pointer_origin(&self, start: usize) -> bool {
        self.plain_origin()
            && self.marks.entries.iter().all(|mark| {
                matches!(
                    mark.kind,
                    Kind::File {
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
        self.insert_str(text);
        self.marks.no_queue_merge = true;
        let lines = text.split('\n').count();
        if lines >= 3 || self.cursor - start > 150 {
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
        true
    }

    pub(in crate::tui) fn note_file(&mut self, start: usize, label: &str, included: bool) {
        self.marks.memory_only |= included;
        // Labels are from the guarded picker. Never infer file context from
        // pasted placeholders or copied reference text in a different chat.
        if label.len() > 2100 || label.chars().any(char::is_control) || self.command_prefix() {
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

    fn files(&self) -> impl DoubleEndedIterator<Item = &Mark> {
        self.marks.entries.iter().filter(|m| {
            // Completing or editing a longer filename must not leave a
            // stale reference pointing into the middle of a token.
            matches!(m.kind, Kind::File { .. })
                && (m.span.start == 0 || self.chars[m.span.start - 1].is_whitespace())
                && self.chars.get(m.span.end).is_none_or(|c| c.is_whitespace())
        })
    }

    fn preview(&self, fold: bool) -> Preview<'_> {
        let mut preview = Preview {
            chars: Cow::Borrowed(&self.chars),
            cursor: self.cursor,
            selected: self.selection(),
            folds: Vec::new(),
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
            let label = if lines > 1 {
                format!("[Pasted {lines} lines]")
            } else {
                format!("[Pasted {} chars]", span.len())
            };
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
    pub(super) fn projected_draft(&self) -> Preview<'_> {
        self.composer
            .preview(self.view.paste_summary && self.user_shell == UserShell::Off)
    }

    #[cfg(test)]
    fn composer_preview(&self) -> (Cow<'_, [char]>, usize) {
        let preview = self.projected_draft();
        (preview.chars, preview.cursor)
    }

    pub(in crate::tui) fn context_hint(&self) -> Option<String> {
        if self.user_shell != UserShell::Off || self.composer.command_prefix() {
            return None;
        }
        let composer = &self.composer;
        let mut hints = Vec::new();
        if self.view.file_context {
            if let Some(selection) = self.current_editor() {
                hints.push(selection.hint());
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
                hints.push(format!("{status} · {label} · Ctrl+X G"));
            }
        }
        if self.view.paste_summary && composer.marks.has_paste() {
            let action = if composer.marks.has_folded_paste() {
                "show"
            } else {
                "fold"
            };
            hints.push(format!("Ctrl+X V {action} paste"));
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
