//! Presentation only. Keep the transcript, prompt context and tool selection
//! intact for private review. A partial answer can still become a tool step.
use crate::tui::state::{AppState, TranscriptEntry};
use crossterm::event::{Event, KeyCode, KeyEventKind};
use std::collections::HashSet;
use uuid::Uuid;

impl AppState {
    pub(in crate::tui) fn quiet_mini(&self) -> bool {
        self.mini_quiet
            && self.mini_replay.is_some()
            && (!self.mini_inspect || self.busy || self.mini_turn.is_some())
    }

    // Without native scrollback, F12 moves between the two private views.
    // The native surface consumes the same key for its starting chat.
    pub(in crate::tui) fn toggle_quiet_review(&mut self, event: &Event) -> bool {
        let Event::Key(key) = event else {
            return false;
        };
        if !self.mini_quiet
            || self.leader_pending()
            || self.mini_replay.is_none()
            || key.code != KeyCode::F(12)
            || key.kind != KeyEventKind::Press
            || !key.modifiers.is_empty()
            || !self.tab_idle()
            || self.mini_turn.is_some()
            || !self.overlay.is_none()
            || !self.composer.is_empty()
            || self.composer.rejected_setup
            || self.composer.has_recall_draft()
            || self.has_files()
            || self.mini_shell_review
        {
            return false;
        }
        self.reset_interrupt();
        self.mini_inspect = !self.mini_inspect;
        self.selected_tool = None;
        self.follow_latest();
        true
    }
}

/// Scan only the entries being rendered. Group by message, including when
/// a call and its text are separated by other rows. Replays have tool IDs.
/// Live completion records also identify the answer if an event was missed.
pub(in crate::tui) fn hidden(state: &AppState, start: usize, end: usize) -> HashSet<Uuid> {
    let mut hidden = HashSet::new();
    let mut settled: Option<&super::summary::TurnSummary> = None;
    let in_progress = state.mini_turn.as_ref().map(|turn| turn.first_entry);
    for (index, entry) in state.transcript[start..end].iter().enumerate().rev() {
        let position = start + index;
        if settled.is_some_and(|turn| position < turn.first_entry) {
            settled = None;
        }
        match entry {
            TranscriptEntry::Tool(card) => {
                if let Some(id) = card.message_id {
                    hidden.insert(id);
                }
            }
            TranscriptEntry::TurnSummary(summary) => {
                settled = Some(summary);
            }
            TranscriptEntry::Assistant { message_id, .. } => {
                if in_progress.is_some_and(|first| position >= first)
                    || state.busy && state.stream_assistant == Some(*message_id)
                    || settled.is_some_and(|turn| {
                        !turn.owns(state)
                            || (turn.answer != Some(*message_id)
                                && !turn.fragments.contains(message_id))
                    })
                {
                    hidden.insert(*message_id);
                }
            }
            _ => {}
        }
    }
    hidden
}
