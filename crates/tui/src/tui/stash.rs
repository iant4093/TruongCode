//! F9 keeps drafts in the current terminal workspace. Copying an eligible
//! draft to local storage is a separate, explicitly reviewed F10 action.
#[path = "stash/saved.rs"]
pub(in crate::tui) mod saved;
use super::{AppState, NoticeKind, Overlay, UserShell};
use crate::cli::attachments::PendingFiles;
use opencode_core::agent::UserAttachment;
use std::{
    collections::VecDeque,
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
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
    text: String,
    cursor: usize,
    selection: super::edit::Selection,
    marks: super::marks::Marks,
    files: PendingFiles,
    bytes: usize,
    created: i64,
}

#[derive(Default)]
pub(super) struct Stash {
    entries: VecDeque<Draft>,
}

impl fmt::Debug for Stash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stash")
            .field("count", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl AppState {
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
            .text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("(files only)")
            .chars()
            .filter(|ch| !ch.is_control())
            .take(120)
            .collect();
        Some(format!("{age}{files}  {preview}"))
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
                "Return to your draft with ↓ before stashing.",
            ));
        }
        if self.composer.chars().len() > MAX_TEXT_BYTES {
            return Err((NoticeKind::Warning, TOO_LONG));
        }
        if !self.has_files() && self.composer.chars().iter().all(|c| c.is_whitespace()) {
            return Err((
                NoticeKind::Info,
                "Type a draft or stage a file before pressing F9.",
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
                "Stash full (50 drafts or 32 MiB). Use F10 to remove a draft.",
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
        self.stash.entries.push_front(Draft {
            id: uuid::Uuid::new_v4(),
            text: self.composer.text(),
            cursor: self.composer.cursor(),
            selection: std::mem::take(&mut self.composer.edit.selection),
            marks: std::mem::take(&mut self.composer.marks),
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
        // Even an empty terminal can open saved drafts from a prior launch.
        self.painted_delete = None;
        self.overlay = Overlay::Stash {
            selected: 0,
            deleting: false,
        };
    }

    pub(in crate::tui) fn restore_blocked(&self) -> Option<&'static str> {
        if self.composer.has_recall_draft() {
            return Some("Return to your draft with ↓ before restoring.");
        }
        if !self.composer.is_empty() || self.has_files() {
            return Some("Stash your current draft and files with F9 before restoring.");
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
            self.push_notice(NoticeKind::Info, "Stash empty. Press F9 to save a draft.");
            return;
        };
        self.close_overlay();
        self.composer.set_text(&draft.text);
        self.composer.cursor = draft.cursor;
        self.composer.edit.selection = draft.selection;
        self.composer.marks = draft.marks;
        self.pending_files = draft.files;
        self.suppress_repeat = true;
    }

    pub(in crate::tui) fn delete_stashed(&mut self) {
        if !self.stash_available() {
            return;
        }
        let Overlay::Stash { selected, deleting } = &mut self.overlay else {
            return;
        };
        if self.stash.entries.is_empty() {
            return;
        }
        self.painted_delete = None;
        if !*deleting {
            *deleting = true;
            return;
        }
        self.stash.entries.remove(*selected);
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
