use super::{Action, Stroke};
use crate::tui::{
    display::Setting,
    state::{AppState, Effect, NoticeKind, TabAction},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};

impl AppState {
    /// Called only in the ordinary composer or for a confirmed leader chord.
    /// An unbound key retains the original route. A disabled command consumes
    /// its former key so it cannot fall through into a destructive action.
    pub(in crate::tui) fn mapped_key(
        &mut self,
        key: KeyEvent,
        leader: bool,
    ) -> Option<Vec<Effect>> {
        if self.keymap.0.is_empty() || self.overlay.is_modal() || !self.prompt_available() {
            return None;
        }
        let stroke = Stroke::pressed(key, leader);
        let picked = self.keymap.bound(stroke);
        if self.overlay.is_completion() && !leader {
            // The visible popup, not the tab strip, owns Tab and navigation.
            if matches!(
                key.code,
                KeyCode::Tab
                    | KeyCode::BackTab
                    | KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::PageDown
                    | KeyCode::PageUp
            ) {
                return None;
            }
            if picked.is_some_and(|a| !a.editor()) {
                return Some(Vec::new());
            }
        }
        let Some(action) = picked else {
            return self.keymap.replaced(stroke).then(Vec::new);
        };
        if key.kind != KeyEventKind::Press
            || self.picker_barrier
            || self.clipboard_barrier
            || self.context_paint_pending()
        {
            return Some(Vec::new());
        }
        self.reset_interrupt();
        self.suppress_repeat = true;
        Some(self.run_binding(action))
    }

    fn run_binding(&mut self, action: Action) -> Vec<Effect> {
        use Action::*;
        match action {
            Leader => {} // handled by the timed leader state before routing
            NextTab | PreviousTab => {
                return self.tab_request(
                    TabAction::Cycle {
                        reverse: action == PreviousTab,
                        unread: false,
                    },
                    false,
                )
            }
            CloseTab => {
                if let Some(id) = self.session_id {
                    return self.tab_request(TabAction::Close(id), false);
                }
            }
            ReopenTab => return self.tab_request(TabAction::Reopen, false),
            Tabs => {
                return self.tab_request(
                    TabAction::Browse {
                        query: String::new(),
                        focus: self.session_id,
                    },
                    false,
                )
            }
            Sessions => return vec![Effect::OpenSessions],
            New if self.worker_parent.is_some() || !self.tab_idle() => {
                self.push_notice(
                    NoticeKind::Warning,
                    "Open a new session from an idle primary chat.",
                );
            }
            New => return vec![Effect::NewSession],
            Agent | PreviousAgent | Variant => {
                return self.cycle_primary_or_variant(action == PreviousAgent, action == Variant)
            }
            Mode if self.worker_parent.is_some() => self.worker_notice(),
            Mode => return self.toggle_mode(),
            Settings => self.open_view(),
            Thinking => self.change_view(Setting::Thinking, false),
            Tools => self.change_view(Setting::Tools, false),
            LineStart | LineEnd => self.composer.line_edge(action == LineEnd, false),
            BufferStart | BufferEnd => self.composer.buffer_edge(action == BufferEnd, false),
            PreviousWord | NextWord => self.composer.horizontal(action == NextWord, true, false),
            DropWord => self.composer.delete_previous_word(),
            DeleteWord => self.composer.delete_word(true),
        }
        if action.editor() {
            self.refresh_completion_overlay();
        }
        Vec::new()
    }

    pub(in crate::tui) fn cycle_primary_or_variant(
        &mut self,
        reverse: bool,
        variant: bool,
    ) -> Vec<Effect> {
        if self.worker_parent.is_some() {
            self.worker_notice();
        } else if self.busy || self.cancelling {
            self.push_notice(
                NoticeKind::Warning,
                "Wait for this turn to finish before changing the agent or reasoning effort.",
            );
        } else if variant {
            return self.stage_variant(Effect::CycleVariant, false);
        } else {
            return self.cycle_agent(reverse);
        }
        Vec::new()
    }
}
