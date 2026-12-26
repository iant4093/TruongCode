//! A denial note is a private, single-use editor. No composer history,
//! draft persistence, clipboard exports or replay of keys to a later prompt.
use super::{AppState, UserShell, Uuid};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_core::permission::engine::PermissionFeedback;
use ratatui::layout::Size;
use zeroize::{Zeroize, Zeroizing};

impl AppState {
    pub(in crate::tui) fn feedback_request(&self) -> Option<Uuid> {
        let modal = self.pending_permission.as_ref()?;
        let id = modal.request.id;
        (self
            .feedback_offer
            .is_some_and(|(request, _)| request == id)
            && self.session_id == Some(modal.request.session_id)
            && self.busy
            && !self.cancelling
            && self.worker_parent.is_none()
            && self.pending_question.is_none()
            && self.pending_secret.is_none()
            && modal.answered.is_none()
            && self.user_shell == UserShell::Off
            && self.overlay.is_none()
            && self.permission_current()
            && !self.terminals.visible()
            && self.pip.is_none())
        .then_some(id)
    }

    pub(in crate::tui) fn offers_note(&self) -> bool {
        self.feedback_request().is_some() && !self.directory_blurred && !self.selection.active()
    }
}

pub(in crate::tui) struct Form {
    pub(in crate::tui) request: Uuid,
    pub(in crate::tui) session: Uuid,
    job: u64,
    epoch: u64,
    pub(in crate::tui) painted: Option<Size>,
    pub(in crate::tui) error: Option<&'static str>,
    pub(in crate::tui) closed: bool,
    text: Zeroizing<String>,
    cursor: usize,
}

impl std::fmt::Debug for Form {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Form")
            .field("request", &self.request)
            .finish_non_exhaustive()
    }
}

impl Form {
    pub(in crate::tui) fn new(request: Uuid, session: Uuid, job: u64, epoch: u64) -> Self {
        Self {
            request,
            session,
            job,
            epoch,
            text: Zeroizing::new(String::with_capacity(PermissionFeedback::MAX_BYTES)),
            cursor: 0,
            painted: None,
            error: None,
            closed: false,
        }
    }

    pub(in crate::tui) fn matches(&self, state: &AppState) -> bool {
        !self.closed
            && Some(self.session) == state.session_id
            && self.epoch == state.transcript_epoch
            && state.feedback_request() == Some(self.request)
    }

    pub(in crate::tui) fn owned(&self, state: &AppState, job: Option<u64>) -> bool {
        self.matches(state) && job == Some(self.job)
    }

    pub(in crate::tui) fn parts(&self) -> (&str, &str) {
        self.text.split_at(self.cursor)
    }

    pub(in crate::tui) fn submission(&self) -> Option<&str> {
        (self.painted.is_some()
            && !self.closed
            && self.error.is_none()
            && !self.text.trim().is_empty())
        .then_some(self.text.as_str())
    }

    fn clear(&mut self) {
        self.text.zeroize();
        self.cursor = 0;
        self.error = None;
        self.painted = None;
    }

    pub(in crate::tui) fn retire(&mut self) {
        self.clear();
        self.closed = true;
    }

    pub(in crate::tui) fn blocked(&mut self) {
        self.clear();
        self.error = Some("Cannot send safely · Ctrl+U to retry");
    }

    pub(in crate::tui) fn insert(&mut self, value: &str) {
        self.painted = None;
        if self.closed || self.error.is_some() || value.is_empty() {
            return;
        }
        if value.len() > PermissionFeedback::MAX_BYTES - self.text.len()
            || (!value.bytes().all(|b| b == b' ') && PermissionFeedback::parse(value).is_none())
        {
            // Never accept just the first half of a correction, including
            // a multi-line paste whose later lines contain a qualification.
            self.error = Some("Use one line, 512 bytes max · Ctrl+U");
            return;
        }
        self.text.insert_str(self.cursor, value);
        self.cursor += value.len();
    }

    pub(in crate::tui) fn edit(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release || self.closed {
            return;
        }
        self.painted = None;
        if key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Char('u' | 'U')) {
            self.clear();
            return;
        }
        if self.error.is_some() || !(key.modifiers - KeyModifiers::SHIFT).is_empty() {
            return;
        }
        let before = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
        let after = self.text[self.cursor..]
            .chars()
            .next()
            .map_or(self.cursor, |c| self.cursor + c.len_utf8());
        match key.code {
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Left => self.cursor = before,
            KeyCode::Right => self.cursor = after,
            KeyCode::Backspace => {
                self.text.replace_range(before..self.cursor, "");
                self.cursor = before;
            }
            KeyCode::Delete => self.text.replace_range(self.cursor..after, ""),
            KeyCode::Char(c) => self.insert(c.encode_utf8(&mut [0; 4])),
            _ => {}
        }
    }
}
