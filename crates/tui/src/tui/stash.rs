//! F9 keeps drafts in the current terminal workspace. Copying an eligible
//! draft to local storage is a separate, explicitly reviewed F10 action.
#[path = "stash/filter.rs"]
pub(in crate::tui) mod filter;
#[path = "stash/saved.rs"]
pub(in crate::tui) mod saved;
use super::{AppState, NoticeKind, Overlay, UserShell};
use crate::cli::attachments::PendingFiles;
use crate::tui::app::draft_pointer::{Frame, Pointer};
use opencode_core::agent::UserAttachment;
use ratatui::layout::{Rect, Size};
use std::{
    collections::VecDeque,
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    sync::{Arc, Weak},
};

const MAX_DRAFTS: usize = 50;
const MAX_TEXT_BYTES: usize = 64 * 1024;
// Includes encoded attachments. One full validated file batch always fits.
const MAX_STASH_BYTES: usize = 32 * 1024 * 1024;

/// Capture the local targets once, before the palette can interrupt a draft.
/// Keep prompt text, attachment bytes and labels out of the menu and Debug.
#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Stamp {
    workspace: PathBuf,
    epoch: u64,
    files: uuid::Uuid,
    latest: Option<uuid::Uuid>,
    draft: u64,
}

struct Draft {
    id: uuid::Uuid,
    text: Arc<String>,
    cursor: usize,
    selection: super::edit::Selection,
    marks: super::marks::Marks,
    external: bool,
    warning: Option<super::RestoredSteer>,
    files: PendingFiles,
    bytes: usize,
    created: i64,
}

impl Draft {
    /// A plain saved copy could not restore these restrictions. Keep them
    /// separate from the marks so a memory restore keeps its original policy.
    fn memory_only(&self) -> bool {
        self.external
            || self.warning.is_some()
            || self.marks.memory_only
            || self.marks.mcp_pin.is_some()
            || self.files.iter().len() != 0
    }

    fn summary(&self, fold: bool) -> std::borrow::Cow<'_, str> {
        self.marks.summary(&self.text, fold)
    }
}

#[derive(Default)]
pub(super) struct Stash {
    entries: VecDeque<Draft>,
    pub(super) filter: filter::Filter,
    filter_fold: bool,
    paging: bool,
    blurred: bool,
    screen: Option<(Size, Rect)>,
    reads: Option<MemoryReads>,
    returning: bool,
    painted: Option<MemoryRow>,
    pointer: Pointer,
}

// Keep only the identities of eligible rows for this visit. A weak
// identity cannot extend the lifetime of a removed draft's text or files.
struct MemoryReads {
    owner: uuid::Uuid,
    epoch: u64,
    ids: Vec<(uuid::Uuid, Weak<String>)>,
}

#[derive(PartialEq, Eq)]
struct MemoryRow {
    owner: uuid::Uuid,
    epoch: u64,
    position: usize,
    id: uuid::Uuid,
}

// Count trailing blank lines too. Never display a later line, or scan
// past a thousand breaks in a pasted draft just to draw its preview.
pub(in crate::tui) fn line_badge(text: &str) -> String {
    match text.matches('\n').take(1000).count() {
        0 => String::new(),
        1000 => " · 1000+ lines".into(),
        n => format!(" · {} lines", n + 1),
    }
}

impl fmt::Debug for Stash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stash")
            .field("count", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl AppState {
    pub(in crate::tui) fn browsing_memory(&self) -> bool {
        matches!(self.overlay, Overlay::Stash { .. })
            || matches!(&self.overlay, Overlay::SavedDrafts(panel) if panel.mode == saved::Mode::MemoryRead)
    }

    pub(in crate::tui) fn clear_memory_reads(&mut self) {
        self.stash.reads = None;
        self.stash.returning = false;
    }

    pub(in crate::tui) fn offer_memory_reads(
        &mut self,
        owner: uuid::Uuid,
        eligible: impl Fn(&saved::Entry) -> bool,
    ) {
        let ids = self
            .stash
            .entries
            .iter()
            .enumerate()
            .filter(|(i, _)| self.memory_candidate(*i).as_ref().is_some_and(&eligible))
            .map(|(_, row)| (row.id, Arc::downgrade(&row.text)))
            .collect();
        self.stash.reads = Some(MemoryReads {
            owner,
            epoch: self.transcript_epoch,
            ids,
        });
    }

    pub(in crate::tui) fn offer_memory_read(&self, index: usize, area: Rect) -> bool {
        area.width >= 42 && area.height >= 7 && self.memory_readable(index)
    }

    pub(in crate::tui) fn memory_readable(&self, index: usize) -> bool {
        let (Some(offers), Some(draft)) = (&self.stash.reads, self.stash.entries.get(index)) else {
            return false;
        };
        self.session_id == Some(offers.owner)
            && offers.epoch == self.transcript_epoch
            && !self.stash.blurred
            && self.stash_available()
            && self.tab_idle()
            && self.stash.filter.rank(index).is_some()
            && !draft.memory_only()
            && offers
                .ids
                .iter()
                .any(|(id, text)| *id == draft.id && text.ptr_eq(&Arc::downgrade(&draft.text)))
    }

    pub(in crate::tui) fn awaiting_memory_read(&self) -> bool {
        self.memory_row().is_some_and(|row| {
            self.stash.painted.as_ref() != Some(&row) && self.memory_readable(row.position)
        })
    }

    pub(in crate::tui) fn returning_to_memory(&self) -> bool {
        self.stash.returning && matches!(self.overlay, Overlay::Stash { .. })
    }

    pub(in crate::tui) fn memory_filter(&self) -> &filter::Filter {
        &self.stash.filter
    }

    pub(in crate::tui) fn memory_only_draft(&self, index: usize) -> bool {
        self.stash
            .entries
            .get(index)
            .is_some_and(Draft::memory_only)
    }

    pub(in crate::tui) fn memory_sample(&self, index: usize, width: usize) -> Option<String> {
        let draft = self.stash.entries.get(index)?;
        let sample = filter::preview(&draft.summary(self.view.paste_summary), width);
        Some(if sample.is_empty() {
            "(files only)".into()
        } else {
            sample
        })
    }

    pub(in crate::tui) fn project_drafts(&mut self, width: usize) {
        match &mut self.overlay {
            Overlay::Stash {
                selected,
                deleting: false,
            } => {
                let fold = self.view.paste_summary;
                if self.stash.filter_fold != fold {
                    self.stash.filter_fold = fold;
                    self.stash.filter.invalidate();
                }
                self.stash.filter.project(
                    width,
                    self.stash.entries.iter().map(|row| row.summary(fold)),
                    selected,
                );
            }
            Overlay::SavedDrafts(panel) if panel.mode == saved::Mode::List => {
                panel.filter.project(
                    width,
                    panel.rows.iter().map(|row| row.text.as_str()),
                    &mut panel.selected,
                );
            }
            _ => {}
        }
    }

    pub(in crate::tui) fn edit_memory_filter(&mut self, key: crossterm::event::KeyEvent) -> bool {
        if self.stash.returning
            || !self.stash_available()
            || !matches!(
                self.overlay,
                Overlay::Stash {
                    deleting: false,
                    ..
                }
            )
            || !self.stash.filter.edit(key)
        {
            return false;
        }
        // Use the same identity, resize and paint checks as paging.
        self.stash.paging = self.stash.filter.active() || !self.stash.entries.is_empty();
        self.interrupt_drafts(None);
        true
    }

    fn memory_row(&self) -> Option<MemoryRow> {
        let Overlay::Stash {
            selected,
            deleting: false,
        } = self.overlay
        else {
            return None;
        };
        self.stash.filter.rank(selected)?;
        Some(MemoryRow {
            owner: self.session_id?,
            epoch: self.transcript_epoch,
            position: selected,
            id: self.stash_id(selected)?,
        })
    }

    pub(in crate::tui) fn paging_stash(&self) -> bool {
        self.stash.paging
            && matches!(
                self.overlay,
                Overlay::Stash {
                    deleting: false,
                    ..
                }
            )
    }

    pub(in crate::tui) fn paged_draft_waiting(&self) -> bool {
        self.paging_stash()
            && (self.stash.painted.is_none() || self.stash.painted != self.memory_row())
    }

    pub(in crate::tui) fn draft_picker_blurred(&self) -> bool {
        self.stash.blurred
            && matches!(
                self.overlay,
                Overlay::Stash { .. } | Overlay::SavedDrafts(_)
            )
    }

    pub(in crate::tui) fn draft_pointer(&mut self) -> &mut Pointer {
        &mut self.stash.pointer
    }

    pub(in crate::tui) fn draft_point(
        &self,
        index: usize,
        line: &str,
    ) -> Option<(uuid::Uuid, bool)> {
        let (id, text) = match &self.overlay {
            Overlay::Stash {
                deleting: false, ..
            } => {
                self.stash.filter.rank(index)?;
                let row = self.stash.entries.get(index)?;
                (row.id, row.text.as_str())
            }
            Overlay::SavedDrafts(panel) if panel.mode == saved::Mode::List => {
                panel.filter.rank(index)?;
                let row = panel.rows.get(index)?;
                (row.id, row.text.as_str())
            }
            _ => return None,
        };
        let complete = !text.is_empty()
            && text.trim() == text
            && !text.chars().any(char::is_control)
            && line.ends_with(text);
        Some((id, complete))
    }

    pub(in crate::tui) fn draft_frame_ready(&self, screen: Size) -> bool {
        self.stash.screen.is_some_and(|(prior, _)| prior == screen)
            && match &self.overlay {
                Overlay::Stash {
                    deleting: false, ..
                } => self.stash.painted.is_some() && self.stash.painted == self.memory_row(),
                Overlay::SavedDrafts(panel) => {
                    panel.mode == saved::Mode::List
                        && panel.pending.is_none()
                        && panel.armed(self.transcript_epoch)
                }
                _ => false,
            }
    }

    pub(in crate::tui) fn pointer_restorable(&self, index: usize) -> bool {
        self.stash
            .entries
            .get(index)
            .is_some_and(|draft| !draft.marks.has_paste() && !draft.marks.native_command)
            && self
                .memory_candidate(index)
                .is_some_and(|entry| !entry.marked())
    }

    pub(in crate::tui) fn paint_drafts(
        &mut self,
        screen: Size,
        area: Rect,
        visible: bool,
        frame: Option<Box<Frame>>,
    ) {
        self.stash.painted = None;
        self.stash.screen = None;
        if self.stash.reads.is_some() && !self.browsing_memory() {
            self.clear_memory_reads();
        }
        if self.draft_picker_blurred() || !self.stash_available() {
            self.stash.pointer = Default::default();
            return;
        }
        self.stash.returning = false;
        if visible {
            self.stash.painted = self.memory_row();
            self.stash.screen = Some((screen, area));
        } else if matches!(&self.overlay, Overlay::SavedDrafts(panel) if panel.visible) {
            self.stash.screen = Some((screen, area));
        }
        let frame = frame.filter(|_| self.draft_frame_ready(screen));
        self.stash.pointer.paint(frame);
    }

    pub(in crate::tui) fn check_draft_screen(&mut self, screen: Size) {
        if self.stash.screen.is_some_and(|(prior, _)| prior != screen) {
            self.interrupt_drafts(None);
        }
    }

    pub(in crate::tui) fn interrupt_drafts(&mut self, focused: Option<bool>) {
        self.stash.pointer = Default::default();
        if let Some(focused) = focused {
            self.stash.blurred = !focused;
        }
        self.stash.painted = None;
        self.stash.screen = None;
        self.painted_delete = None;
        if let Overlay::Stash { deleting, .. } = &mut self.overlay {
            if self.stash.filter.active() {
                *deleting = false;
            }
        }
        if let Overlay::SavedDrafts(panel) = &mut self.overlay {
            panel.disarm();
            if panel.mode == saved::Mode::Delete && panel.filter.active() {
                panel.mode = saved::Mode::List;
            }
        }
    }

    pub(in crate::tui) fn page_stash(&mut self, selected: usize) {
        if self.stash_available() && self.stash_id(selected).is_some() {
            self.stash.paging = true;
            self.stash.painted = None;
            self.painted_delete = None;
            self.overlay = Overlay::Stash {
                selected,
                deleting: false,
            };
        }
    }

    pub(super) fn stash_id(&self, index: usize) -> Option<uuid::Uuid> {
        Some(self.stash.entries.get(index)?.id)
    }

    pub(in crate::tui) fn stash_len(&self) -> usize {
        self.stash.entries.len()
    }

    pub(in crate::tui) fn stash_available(&self) -> bool {
        self.worker_parent.is_none()
            && self.user_shell == UserShell::Off
            && self.pending_secret.is_none()
            && self.pending_question.is_none()
            && self.pending_permission.is_none()
    }

    pub(in crate::tui) fn stash_preview(&self, index: usize, now: i64) -> Option<String> {
        if !self.stash_available() {
            return None;
        }
        let draft = self.stash.entries.get(index)?;
        let age = crate::tui::sessions::format_session_age(draft.created, now);
        let count = draft.files.iter().len();
        let files = match count {
            0 => String::new(),
            1 => " · 1 file".into(),
            n => format!(" · {n} files"),
        };
        let preview: String = draft
            .summary(self.view.paste_summary)
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("(files only)")
            .chars()
            .filter(|ch| !ch.is_control())
            .take(120)
            .collect();
        let lines = line_badge(&draft.text);
        Some(format!("{age}{files}{lines}  {preview}"))
    }

    pub(in crate::tui) fn stash_stamp(&self) -> Stamp {
        let mut draft = DefaultHasher::new();
        let chars = self.composer.chars();
        // Over-limit prompts cannot be stashed. Do not scan a giant paste.
        chars.len().hash(&mut draft);
        if chars.len() <= MAX_TEXT_BYTES {
            chars.hash(&mut draft);
        }
        self.composer.cursor().hash(&mut draft);
        self.composer.edit.selection.anchor.hash(&mut draft);
        self.composer.history_pos.hash(&mut draft);
        Stamp {
            workspace: self.workspace_root.clone(),
            epoch: self.transcript_epoch,
            files: self.pending_files.batch_id(),
            latest: self.stash.entries.front().map(|draft| draft.id),
            draft: draft.finish(),
        }
    }

    pub(in crate::tui) fn stash_size(&self) -> Result<usize, (NoticeKind, &'static str)> {
        const TOO_LONG: &str = "Stash text is limited to 64 KiB. Your draft was kept.";
        if self.composer.has_recall_draft() {
            return Err((
                NoticeKind::Warning,
                "Return to your draft before stashing. Use Ctrl+P → Return to draft.",
            ));
        }
        if self.composer.chars().len() > MAX_TEXT_BYTES {
            return Err((NoticeKind::Warning, TOO_LONG));
        }
        if !self.has_files() && self.composer.chars().iter().all(|c| c.is_whitespace()) {
            return Err((
                NoticeKind::Info,
                "Type a draft or stage a file before stashing.",
            ));
        }
        let text_bytes: usize = self.composer.chars().iter().map(|ch| ch.len_utf8()).sum();
        let file_bytes: usize = self
            .pending_files
            .iter()
            .map(|file| match file {
                UserAttachment::Image(image) => image.data.len(),
                UserAttachment::Document(pdf) => pdf.data.len(),
                UserAttachment::Recording(recording) => recording.data.len(),
            })
            .sum();
        let bytes = text_bytes.saturating_add(file_bytes);
        let used = self
            .stash
            .entries
            .iter()
            .map(|draft| draft.bytes)
            .sum::<usize>();
        if text_bytes > MAX_TEXT_BYTES {
            return Err((NoticeKind::Warning, TOO_LONG));
        }
        if self.stash_len() >= MAX_DRAFTS || bytes > MAX_STASH_BYTES.saturating_sub(used) {
            return Err((
                NoticeKind::Warning,
                "Stash full (50 drafts or 32 MiB). Browse drafts to remove one.",
            ));
        }
        Ok(bytes)
    }

    pub(in crate::tui) fn stash_draft(&mut self) {
        if !self.stash_available() {
            return;
        }
        let bytes = match self.stash_size() {
            Ok(bytes) => bytes,
            Err((kind, message)) => {
                self.push_notice(kind, message);
                return;
            }
        };
        self.composer.marks.memory_only |=
            self.composer.edit.private || self.composer.rejected_setup;
        // No previous drawing, pointer target or send authorization can
        // stand in for seeing the draft again after a restore.
        self.composer.marks.invalidate_projection();
        self.composer.invalidate_steer();
        self.stash.entries.push_front(Draft {
            id: uuid::Uuid::new_v4(),
            text: Arc::new(self.composer.text()),
            cursor: self.composer.cursor(),
            selection: std::mem::take(&mut self.composer.edit.selection),
            marks: std::mem::take(&mut self.composer.marks),
            external: self.composer.edit.external_input,
            warning: self.composer.restored_steer,
            files: std::mem::take(&mut self.pending_files),
            bytes,
            created: opencode_core::now_millis(),
        });
        self.composer.clear();
        self.close_overlay();
    }

    pub(in crate::tui) fn open_stash(&mut self) {
        if !self.stash_available() {
            return;
        }
        self.clear_memory_reads();
        // Even an empty terminal can open saved drafts from a prior launch.
        self.stash.filter.reset();
        self.stash.paging = false;
        self.stash.painted = None;
        self.stash.screen = None;
        self.stash.blurred = false;
        self.stash.pointer = Default::default();
        self.painted_delete = None;
        self.overlay = Overlay::Stash {
            selected: 0,
            deleting: false,
        };
    }

    pub(in crate::tui) fn restore_blocked(&self) -> Option<&'static str> {
        if self.composer.has_recall_draft() {
            return Some("Return to your draft before restoring. Use Ctrl+P → Return to draft.");
        }
        if !self.composer.is_empty() || self.has_files() {
            return Some("Stash your current draft and files before restoring.");
        }
        None
    }

    pub(in crate::tui) fn restore_stash(&mut self, index: usize) {
        if !self.stash_available() {
            return;
        }
        if let Some(reason) = self.restore_blocked() {
            if matches!(self.overlay, Overlay::Stash { .. }) {
                self.close_overlay();
            }
            self.push_notice(NoticeKind::Warning, reason);
            return;
        }
        let Some(draft) = self.stash.entries.remove(index) else {
            self.push_notice(
                NoticeKind::Info,
                if self.keymap.stash_on_f9() {
                    "Stash empty. Press F9 to save a draft."
                } else {
                    "Stash empty. Use Ctrl+P and choose Stash prompt."
                },
            );
            return;
        };
        self.close_overlay();
        self.composer.set_text(&draft.text);
        self.composer.cursor = draft.cursor;
        self.composer.edit.selection = draft.selection;
        self.composer.marks = draft.marks;
        self.composer.edit.external_input = draft.external;
        self.composer.restored_steer = draft.warning;
        self.pending_files = draft.files;
        self.suppress_repeat = true;
        // Some terminals encode a held key as several independent presses.
        // Drain typeahead before the restored text and files can be sent.
        self.picker_barrier = true;
    }

    pub(in crate::tui) fn delete_stashed(&mut self) {
        if !self.stash_available() {
            return;
        }
        let Overlay::Stash { selected, deleting } = &mut self.overlay else {
            return;
        };
        if self.stash.entries.is_empty() || self.stash.filter.rank(*selected).is_none() {
            return;
        }
        self.painted_delete = None;
        if !*deleting {
            *deleting = true;
            return;
        }
        let removed = self.stash.entries.remove(*selected);
        if let (Some(reads), Some(row)) = (&mut self.stash.reads, removed) {
            reads.ids.retain(|(id, _)| *id != row.id);
        }
        self.stash.filter.invalidate();
        self.stash.painted = None;
        *deleting = false;
        if self.stash.entries.is_empty() {
            self.close_overlay();
        } else {
            *selected = (*selected).min(self.stash.entries.len() - 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_read_offers_never_move_to_another_id_or_replacement_text() {
        let mut state = AppState::new("/workspace");
        let owner = uuid::Uuid::new_v4();
        state.session_id = Some(owner);
        state.composer.set_text("earlier");
        state.stash_draft();
        state.composer.set_text("later");
        state.stash_draft();
        state.open_stash();
        state.offer_memory_reads(owner, |entry| entry.text == "later");
        assert!(state.memory_readable(0) && !state.memory_readable(1));
        state.stash.entries.swap(0, 1);
        assert!(!state.memory_readable(0) && state.memory_readable(1));
        let old = state.stash.entries[1].id;
        state.stash.entries[1].id = uuid::Uuid::new_v4();
        assert!(!state.memory_readable(1));
        state.stash.entries[1].id = old;
        assert!(state.memory_readable(1));
        state.stash.entries[1].text = Arc::new("replacement".to_owned());
        assert!(!state.memory_readable(1));
        state.open_stash();
        assert!(state.stash.reads.is_none());
    }

    #[test]
    fn stash_keeps_file_only_snapshots_and_refuses_to_replace_staged_files() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tiny.pdf");
        let original = b"%PDF-1.7\noriginal\n%%EOF";
        std::fs::write(&path, original).unwrap();
        let mut state = AppState::new(root.path());
        state.pending_files.append(&path).unwrap();
        state.stash_draft();
        assert!(!state.has_files());
        assert_eq!(state.stash_len(), 1);
        assert!(state
            .stash_preview(0, opencode_core::now_millis())
            .unwrap()
            .contains("1 file"));
        assert!(!format!("{state:?}").contains("JVBER"));
        std::fs::write(&path, b"%PDF-1.7\nnew\n%%EOF").unwrap();
        state.pending_files.append(&path).unwrap();
        state.restore_stash(0);
        assert_eq!(state.stash_len(), 1);
        assert!(state.pending_files.remove(0));
        std::fs::remove_file(path).unwrap();
        state.restore_stash(0);
        assert_eq!(state.stash_len(), 0);
        assert!(state.composer.is_empty());
        assert!(matches!(state.pending_files.iter().next(),
            Some(UserAttachment::Document(pdf)) if pdf.data == opencode_core::encode_base64(original)));
    }

    #[test]
    fn stash_line_badges_count_empty_lines_without_exposing_later_text() {
        assert_eq!(line_badge(""), "");
        assert_eq!(line_badge("one"), "");
        assert_eq!(line_badge("one\r\ntwo\n"), " · 3 lines");
        assert_eq!(line_badge(&"\n".repeat(999)), " · 1000 lines");
        assert_eq!(line_badge(&"\n".repeat(1000)), " · 1000+ lines");
        assert_eq!(line_badge(&"\n".repeat(64 * 1024)), " · 1000+ lines");
    }

    #[test]
    fn stash_checks_byte_and_count_limits_without_dropping_an_older_draft() {
        let mut state = AppState::new("/workspace");
        state.composer.set_text(&"λ".repeat(MAX_TEXT_BYTES / 2 + 1));
        state.stash_draft();
        assert_eq!(state.stash_len(), 0);
        assert_eq!(state.composer.text().len(), MAX_TEXT_BYTES + 2);
        for index in 0..MAX_DRAFTS {
            state.composer.set_text(&format!("entry {index}"));
            state.stash_draft();
        }
        state.composer.set_text("still here");
        state.stash_draft();
        assert_eq!(state.stash_len(), MAX_DRAFTS);
        assert_eq!(state.composer.text(), "still here");
        state.composer.clear();
        state.restore_stash(MAX_DRAFTS - 1);
        assert_eq!(state.composer.text(), "entry 0");
    }
}
