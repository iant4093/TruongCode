//! The path in a draft, paste or previous prompt is never an instruction.
//! An explicit key can nominate exactly one visible local file for review.
use crate::{
    local_context::file::Stamp,
    tui::{
        editor, excerpt,
        state::{stash, AppState, Overlay},
        tabs::Identity,
    },
};
use opencode_core::AgentMode;
use opencode_tools::path_guard::protected_component;
use ratatui::layout::Size;
use std::{fmt, ops::Range, path::Path, sync::Weak};
use uuid::Uuid;
use zeroize::Zeroizing;

fn candidate(text: &str, whole: bool) -> Option<&str> {
    if text.trim() != text || text.chars().any(char::is_control) {
        return None;
    }
    let raw = if whole {
        text.strip_prefix("/attach ").unwrap_or(text)
    } else {
        text
    };
    let path = super::unquote(raw);
    if !excerpt::valid_relative(path)
        || path.starts_with(['!', '@', '~', '-'])
        || path.contains(['"', '\'', '*', '?', '<', '>', '|'])
        || path.chars().any(|ch| {
            ch.is_whitespace() && ch != ' '
                || matches!(ch, '\u{ad}' | '\u{2060}'..='\u{206f}' | '\u{fffd}')
        })
        || path
            .split('/')
            .any(|part| part.ends_with('.') || protected_component(part))
        || editor::sensitive_line(path)
    {
        return None;
    }
    Some(path)
}

#[derive(Clone)]
pub(in crate::tui) struct Selection {
    pub(in crate::tui) path: Zeroizing<String>,
    pub(in crate::tui) paste: Option<Range<usize>>,
    pub(in crate::tui) mime: &'static str,
    pub(in crate::tui) limit: usize,
    owner: Identity,
    stamp: stash::Stamp,
    revision: Weak<()>,
    model: String,
    mode: AgentMode,
    agent: Option<String>,
}

impl Selection {
    pub(in crate::tui) fn capture(state: &AppState, session: Uuid) -> Option<Self> {
        if !state.overlay.is_none()
            || !state.workspace_idle(session)
            || state
                .composer
                .restored_steer
                .is_some_and(|review| !review.painted)
        {
            return None;
        }
        let (draft, paste) = state
            .composer
            .attachment_draft(session, state.pending_files.batch_id())?;
        let text = Zeroizing::new(draft);
        let path = candidate(&text, paste.is_none())?;
        let (mime, limit) = state
            .pending_files
            .image_or_document(Path::new(path))
            .ok()?;
        let selection = Self {
            path: Zeroizing::new(path.to_owned()),
            paste,
            mime,
            limit,
            owner: state.tabs.find(session)?.identity(),
            stamp: state.stash_stamp(),
            revision: state.composer.projection_revision(),
            model: state.displayed_model().to_owned(),
            mode: state.mode,
            agent: state.active_agent.clone(),
        };
        selection.current(state).then_some(selection)
    }

    pub(in crate::tui) fn current(&self, state: &AppState) -> bool {
        state.tab_idle()
            && state.worker_parent.is_none()
            && !state.directory_blurred
            && !state.terminals.focused()
            && !state.quit_armed
            && !state.debug.panel
            && !state.selection.active()
            && !state.picker_barrier
            && !state.clipboard_barrier
            && !state.history_barrier
            && state.selected_attachment().is_none()
            && state.session_id == Some(self.owner.id)
            && state
                .tabs
                .find(self.owner.id)
                .is_some_and(|tab| tab.identity() == self.owner)
            && self.revision.ptr_eq(&state.composer.projection_revision())
            && state.stash_stamp() == self.stamp
            && self.agent == state.active_agent
            && self.mode == state.mode
            && self.model == state.displayed_model()
            && state
                .composer
                .attachment_draft(self.owner.id, state.pending_files.batch_id())
                .is_some_and(|(draft, paste)| {
                    let draft = Zeroizing::new(draft);
                    self.paste == paste
                        && candidate(&draft, paste.is_none()) == Some(self.path.as_str())
                })
    }
}

#[derive(Clone)]
pub struct Review {
    pub(in crate::tui) selection: Selection,
    pub(in crate::tui) file: Stamp,
    pub(in crate::tui) screen: Option<Size>,
    id: Uuid,
    blocked: bool,
}

impl fmt::Debug for Review {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AttachmentReview")
    }
}

impl PartialEq for Review {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.screen == other.screen && self.blocked == other.blocked
    }
}

impl Review {
    pub(in crate::tui) fn new(selection: Selection, file: Stamp) -> Self {
        Self {
            selection,
            file,
            screen: None,
            blocked: false,
            id: Uuid::new_v4(),
        }
    }

    pub(in crate::tui) fn current(&self, state: &AppState) -> bool {
        !self.blocked && self.selection.current(state)
    }

    pub(in crate::tui) fn block(&mut self) {
        self.screen = None;
        self.blocked = true;
    }
}

impl AppState {
    pub(in crate::tui) fn close_attachment_review(&mut self) {
        if matches!(self.overlay, Overlay::AttachmentReview(_)) {
            self.close_overlay();
            self.suppress_repeat = true;
            self.picker_barrier = true;
            self.composer.invalidate_steer();
        }
    }
}
