//! A click on the workspace label opens a review. It is not a
//! clipboard command and owns neither the prompt nor a copy ticket.
use super::{AppState, CopyTarget, Intent};
use crate::tui::{display::TranscriptDisplay, tabs::Identity};
use crossterm::event::{
    MouseButton::Left,
    MouseEvent,
    MouseEventKind::{Down, Up},
};
use ratatui::layout::{Rect, Size};
use std::sync::Weak;

#[derive(Debug, Clone)]
struct Draft(Weak<()>);
impl PartialEq for Draft {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct DirectoryPointer {
    pub(in crate::tui) screen: Size,
    hit: Rect,
    pub(in crate::tui) pressed: Option<(u16, u16)>,
    session: Identity,
    epoch: u64,
    view: TranscriptDisplay,
    root: std::path::PathBuf,
    name: String,
    mode: opencode_core::AgentMode,
    agent: Option<String>,
    model: String,
    entries: usize,
    draft: Draft,
    cursor: usize,
}

impl std::fmt::Debug for DirectoryPointer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectoryPointer")
            .field("hit", &self.hit)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) enum DirectorySource {
    Command(Box<Intent>),
    Label(Box<DirectoryPointer>),
}

impl DirectorySource {
    pub(in crate::tui) fn current(&self, state: &AppState) -> bool {
        match self {
            Self::Command(intent) => {
                state.composer.copy_origin()
                    && intent.matches(CopyTarget::Directory)
                    && state.composer.copy_intent.as_ref() == Some(intent)
                    && Intent::current(state).as_ref() == Some(intent)
            }
            Self::Label(target) => target.current(state),
        }
    }
}

impl DirectoryPointer {
    fn current(&self, state: &AppState) -> bool {
        state.session_id == Some(self.session.id)
            && state
                .tabs
                .find(self.session.id)
                .is_some_and(|tab| tab.identity() == self.session)
            && state.transcript_epoch == self.epoch
            && state.transcript.len() == self.entries
            && state.view == self.view
            && state.view.mouse_capture
            && state.workspace_root == self.root
            && state.workspace_name == self.name
            && state.mode == self.mode
            && state.active_agent == self.agent
            && state.displayed_model() == self.model
            && state.composer.cursor() == self.cursor
            && self.draft.0.ptr_eq(&state.composer.projection_revision())
            && state.composer.copy_intent.is_none()
            && state.composer.selection().is_none()
    }
}

impl AppState {
    pub(in crate::tui) fn offers_directory(&self) -> bool {
        self.offers_latest()
            && self.view.mouse_capture
            && self.tab_idle()
            && !self.directory_blurred
            && !self.clipboard_barrier
            && !self.history_barrier
            && self.worker_parent.is_none()
            && !self.has_files()
            && self.tabs.running.is_empty()
            && self.composer.selection().is_none()
            && self.composer.copy_intent.is_none()
    }

    pub(in crate::tui) fn bind_directory(
        &mut self,
        screen: Size,
        hit: Rect,
        prior: Option<Box<DirectoryPointer>>,
    ) {
        if !self.offers_directory() {
            return;
        }
        if let Some(target) =
            prior.filter(|p| p.screen == screen && p.hit == hit && p.current(self))
        {
            self.directory_pointer = Some(target);
            return;
        }
        let Some(owner) = self.session_id.and_then(|id| self.tabs.find(id)) else {
            return;
        };
        self.directory_pointer = Some(Box::new(DirectoryPointer {
            screen,
            hit,
            pressed: None,
            session: owner.identity(),
            epoch: self.transcript_epoch,
            view: self.view,
            root: self.workspace_root.clone(),
            name: self.workspace_name.clone(),
            mode: self.mode,
            agent: self.active_agent.clone(),
            model: self.displayed_model().to_owned(),
            entries: self.transcript.len(),
            draft: Draft(self.composer.projection_revision()),
            cursor: self.composer.cursor(),
        }));
    }

    pub(in crate::tui) fn directory_click(
        &mut self,
        mouse: MouseEvent,
        pressed: Option<(u16, u16)>,
    ) -> bool {
        let point = (mouse.column, mouse.row);
        if !mouse.modifiers.is_empty()
            || !matches!(mouse.kind, Down(Left) | Up(Left))
            || !self.offers_directory()
            || !self
                .directory_pointer
                .as_ref()
                .is_some_and(|p| p.hit.contains(point.into()) && p.current(self))
        {
            return false;
        }
        if mouse.kind == Down(Left) {
            if let Some(pointer) = &mut self.directory_pointer {
                pointer.pressed = Some(point)
            }
        } else if pressed != Some(point) {
            return false;
        }
        self.tab_pointer.clear();
        self.scrollbar_input = None;
        true
    }
}
