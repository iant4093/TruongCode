//! Long sent prompts can be inspected one at a time. The original text
//! stays in the transcript. Only the replay-local position is transient.
use super::super::state::{AppState, NoticeKind, TranscriptEntry};

impl AppState {
    pub(in crate::tui) fn would_fold(text: &str) -> bool {
        text.len() > 1024 || text.lines().nth(8).is_some()
    }

    pub(in crate::tui) fn long_prompt(&self, index: usize) -> bool {
        if !self.view.fold_prompts {
            return false;
        }
        let Some(TranscriptEntry::User { text }) = self.transcript.get(index) else {
            return false;
        };
        // Bound the line count check. Even multi-megabyte unbroken input
        // must reach the folded branch before any wrapping or scanning.
        Self::would_fold(text)
            && !self.media_history.contains(index)
            && !opencode_core::agent::starts_with_background_result(text)
    }

    pub(in crate::tui) fn prompt_folded(&self, index: usize) -> bool {
        self.long_prompt(index)
            && self.expanded_prompt != Some((self.session_id, self.transcript_epoch, index))
    }

    pub(in crate::tui) fn clear_prompt_folds(&mut self) {
        self.tabs.collapse_prompts();
        self.collapse_current_prompt();
    }

    fn collapse_current_prompt(&mut self) {
        self.expanded_prompt = None;
        self.selection.clear();
        self.scrollbar_input = None;
        self.find_focus = None;
    }

    pub(in crate::tui) fn toggle_prompt_fold(&mut self) {
        if !self.view.fold_prompts {
            self.push_notice(
                NoticeKind::Info,
                "Enable /settings fold prompts to inspect one long prompt at a time.",
            );
            return;
        }
        // Don't reveal a different prompt when an explicit selection
        // points at a short message, a tool, or an unrelated answer.
        let target = if self.selected_tool.is_some() {
            None
        } else if self.follow_latest {
            (0..self.transcript.len()).rfind(|&index| self.long_prompt(index))
        } else {
            self.navigation_cursor
                .or(self.viewport_entry)
                .filter(|&index| self.long_prompt(index))
        };
        let Some(index) = target else {
            self.push_notice(
                NoticeKind::Info,
                "Select a folded prompt in /timeline first.",
            );
            return;
        };
        let show = self.prompt_folded(index);
        self.collapse_current_prompt();
        if show {
            self.expanded_prompt = Some((self.session_id, self.transcript_epoch, index));
        }
        self.jump_to_entry(index);
    }
}
