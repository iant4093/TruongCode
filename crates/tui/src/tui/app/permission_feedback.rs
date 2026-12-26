use super::{Event, Host, PermissionDecision};
use crate::tui::state::feedback::Form;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use zeroize::Zeroize;

impl Host {
    pub(super) fn note_captures_input(&self) -> bool {
        self.state.permission_note.is_some() || self.state.note_barrier
    }

    pub(super) fn open_permission_note(&mut self, key: KeyEvent) -> bool {
        if !matches!(key.code, KeyCode::Char('r' | 'R'))
            || !(key.modifiers - KeyModifiers::SHIFT).is_empty()
            || !self.state.offers_note()
        {
            return false;
        }
        if key.kind != KeyEventKind::Press
            || !self.can_grant_tool()
            || self.state.permission_view.is_none_or(|v| v.press.is_some())
        {
            return true;
        }
        let (Some(request), Some(job)) = (self.state.feedback_request(), self.active_job) else {
            return true;
        };
        if self.state.feedback_offer == Some((request, job))
            && self
                .runtime
                .permission_engine
                .can_deny_with_feedback(request, self.session_id)
        {
            self.state.invalidate_permission_frame();
            self.state.permission_note = Some(Box::new(Form::new(
                request,
                self.session_id,
                job,
                self.state.transcript_epoch,
            )));
        }
        true
    }

    fn close_permission_note(&mut self) {
        self.state.permission_note = None;
        self.state.invalidate_permission_frame();
        self.state.suppress_repeat = true;
        self.state.note_barrier = true;
    }

    pub(super) fn handle_note_event(&mut self, event: Event) {
        match event {
            Event::Paste(mut text) => {
                if !self.state.directory_blurred {
                    if let Some(note) = self.state.permission_note.as_mut() {
                        note.insert(&text);
                    }
                }
                text.zeroize();
            }
            Event::Key(key)
                if key.kind != KeyEventKind::Release && self.state.permission_note.is_some() =>
            {
                if key.kind == KeyEventKind::Press
                    && ((key.code == KeyCode::Esc && key.modifiers.is_empty())
                        || (matches!(key.code, KeyCode::Char('c' | 'C'))
                            && key.modifiers == KeyModifiers::CONTROL))
                {
                    self.close_permission_note();
                } else if self.state.directory_blurred {
                    // Ignore text and confirmation while another window has focus.
                } else if key.code == KeyCode::Enter
                    && key.modifiers.is_empty()
                    && key.kind == KeyEventKind::Press
                {
                    self.submit_permission_note();
                } else if let Some(note) = &mut self.state.permission_note {
                    note.edit(key);
                }
            }
            _ => {}
        }
    }

    fn submit_permission_note(&mut self) {
        let Some(note) = self.state.permission_note.as_ref() else {
            return;
        };
        let Some(text) = note.submission() else {
            return;
        };
        let request = note.request;
        if note.owned(&self.state, self.active_job)
            && self.state.offers_note()
            && self.active_clipboard.is_none()
            && self.owns_tool_prompt()
            && self
                .runtime
                .permission_engine
                .can_deny_with_feedback(request, self.session_id)
        {
            let Some(feedback) = self.runtime.permission_feedback(text) else {
                if let Some(note) = &mut self.state.permission_note {
                    note.blocked();
                }
                return;
            };
            if self
                .runtime
                .permission_engine
                .deny_with_feedback(request, self.session_id, feedback)
            {
                if let Some(modal) = &mut self.state.pending_permission {
                    modal.answered = Some(PermissionDecision::Deny);
                }
                self.state.followups.pause();
                self.close_permission_note();
                return;
            }
        }
        // Keep ownership of input even when a concurrent completion or a
        // cancellation removes the prompt. Never type into its successor.
        if let Some(note) = &mut self.state.permission_note {
            note.retire();
        }
    }
}
