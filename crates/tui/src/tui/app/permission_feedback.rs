use super::{Event, Host, PermissionDecision};
use crate::tui::state::feedback::Form;
use crate::tui::state::permission::StopSource;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::sync::Arc;
use uuid::Uuid;
use zeroize::Zeroize;

impl Host {
    pub(super) fn permission_stop_source(&self) -> Option<StopSource> {
        let runner = self.active_parent(self.session_id)?;
        if runner.is_cancelled() || runner.config().workspace_root != self.runtime.workspace_root {
            return None;
        }
        Some(StopSource {
            job: self.active_job?,
            requester: Arc::downgrade(&runner.config().permission_requester),
            engine: Arc::downgrade(&self.runtime.permission_engine),
        })
    }

    fn owns_painted_tool(&self, request: Uuid) -> bool {
        self.permission_stop_source()
            .is_some_and(|owner| self.state.permission_stop_matches(&owner))
            && self.can_grant_tool()
            && self
                .runtime
                .permission_engine
                .can_deny_with_feedback(request, self.session_id)
    }

    pub(super) fn reviewed_read_decline(&self, key: KeyEvent) -> Option<Uuid> {
        let plain = match key.code {
            KeyCode::Esc => key.modifiers.is_empty(),
            KeyCode::Char('n' | 'N') => (key.modifiers - KeyModifiers::SHIFT).is_empty(),
            _ => false,
        };
        if !plain || key.kind != KeyEventKind::Press {
            return None;
        }
        self.reviewed_read_target()
    }

    fn reviewed_read_target(&self) -> Option<Uuid> {
        let request = self.state.reviewed_read_prompt()?;
        let runner = self.turn_runner.as_ref()?;
        (self.same_tab_route(runner)
            && Arc::ptr_eq(
                &runner.config().permission_requester,
                &self.runtime.permission_requester,
            )
            && self.owns_painted_tool(request))
        .then_some(request)
    }

    /// This action is never inferred from ordinary Deny or a failed
    /// batch. The reviewed read and the shortcut must both be visible.
    pub(super) fn deny_step_reads(&mut self, key: KeyEvent) -> bool {
        if !matches!(key.code, KeyCode::Char('b' | 'B'))
            || !(key.modifiers - KeyModifiers::SHIFT).is_empty()
            || !self
                .state
                .permission_view
                .is_some_and(|view| view.step_reads)
        {
            return false;
        }
        if key.kind != KeyEventKind::Press {
            return true;
        }
        let Some(request) = self.reviewed_read_target() else {
            return true;
        };
        self.state.suppress_repeat = true;
        if self
            .runtime
            .permission_engine
            .decline_step_reads(request, self.session_id)
        {
            if let Some(modal) = &mut self.state.pending_permission {
                modal.answered = Some(PermissionDecision::Deny);
            }
            self.state.followups.pause();
        }
        self.state.invalidate_permission_frame();
        true
    }

    pub(super) fn finish_permission_answer(
        &mut self,
        request: Uuid,
        decision: PermissionDecision,
        accepted: bool,
    ) {
        if accepted && decision == PermissionDecision::Deny {
            self.state.followups.pause();
        }
        if !accepted {
            self.state.permission_response_lost(request);
        }
    }

    /// A stop is for the job that opened the displayed tool request. It
    /// sends no permission response. The cancelled tool drops its own wait.
    pub(super) fn stop_permission_turn(&mut self, key: KeyEvent) -> bool {
        if key.modifiers != KeyModifiers::CONTROL || !matches!(key.code, KeyCode::Char('c' | 'C')) {
            return false;
        }
        let Some(request) = self.state.permission_stop_request() else {
            return false;
        };
        if key.kind == KeyEventKind::Press && self.owns_painted_tool(request) {
            self.state.reset_interrupt();
            self.state.cancelling = true;
            self.state.suppress_repeat = true;
            self.state.invalidate_permission_frame();
            self.cancel_turn();
        }
        true
    }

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
