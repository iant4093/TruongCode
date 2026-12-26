//! A gesture may open one folded range in the private composer. Neither
//! the gesture nor the rendered targets retain text or issue a command.

use super::{Guard, Host};
use crate::tui::{state::AppState, tabs::Identity};
use crossterm::event::{
    MouseButton::Left,
    MouseEvent,
    MouseEventKind::{Down, Up},
};
use ratatui::layout::{Rect, Size};
use std::{
    ops::Range,
    sync::{Arc, Weak},
};

#[derive(Debug)]
pub(in crate::tui) struct Labels {
    revision: Weak<()>,
    cursor: usize,
    area: Rect,
    pub(in crate::tui) rows: Vec<(Rect, Range<usize>)>,
}

impl Labels {
    fn revision(state: &AppState) -> Option<Weak<()>> {
        if !state.view.mouse_capture
            || !state.view.paste_summary
            || !state.overlay.is_none()
            || !state.prompt_available()
            || state.terminals.focused()
            || state.worker_parent.is_some()
            || state.directory_blurred
            || state.leader_pending()
            || state.selection.active()
            || state.status_location().is_some()
            || state.restored_review().is_some()
            || state.quit_armed
            || state.debug.panel
            || state.clipboard_barrier
            || state.picker_barrier
            || state.history_barrier
        {
            return None;
        }
        state.composer.paste_revision()
    }

    pub(in crate::tui) fn new(state: &AppState, area: Rect) -> Option<Self> {
        Some(Self {
            revision: Self::revision(state)?,
            cursor: state.composer.cursor(),
            area,
            rows: Vec::new(),
        })
    }

    fn current(&self, state: &AppState) -> bool {
        self.cursor == state.composer.cursor()
            && Self::revision(state).is_some_and(|revision| self.revision.ptr_eq(&revision))
    }
}

pub(super) struct Pointer {
    pub(super) screen: Size,
    labels: Labels,
    tab: Identity,
    owner: Weak<()>,
    sequence: u64,
    job: Option<u64>,
    epoch: u64,
    pressed: Option<(u16, u16)>,
}

impl Pointer {
    fn current(&self, host: &Host) -> bool {
        self.tab.id == host.session_id
            && host.state.session_id == Some(self.tab.id)
            && host
                .state
                .tabs
                .find(self.tab.id)
                .is_some_and(|tab| tab.identity() == self.tab)
            && self.owner.ptr_eq(&Arc::downgrade(&host.checkout_owner))
            && self.sequence == host.job_seq
            && self.job == host.active_job
            && self.epoch == host.state.transcript_epoch
            && host.state.workspace_root == host.runtime.workspace_root
            && !host.quitting
            && host.active_clipboard.is_none()
            && host.terminal_action.is_none()
            && host.subtask.is_none()
            && self.labels.current(&host.state)
    }
}

impl Host {
    pub(super) fn paint_paste_labels(&mut self, screen: Size) {
        let prior = self.paste_pointer.take();
        let Some(labels) = self.state.paste_labels.take() else {
            return;
        };
        if let Some(prior) = prior.filter(|p| {
            p.screen == screen
                && p.labels.area == labels.area
                && p.labels.rows == labels.rows
                && p.current(self)
        }) {
            self.paste_pointer = Some(prior);
            return;
        }
        let Some(tab) = self.state.tabs.find(self.session_id) else {
            return;
        };
        let pointer = Pointer {
            screen,
            labels: *labels,
            tab: tab.identity(),
            owner: Arc::downgrade(&self.checkout_owner),
            sequence: self.job_seq,
            job: self.active_job,
            epoch: self.state.transcript_epoch,
            pressed: None,
        };
        if pointer.current(self) {
            self.paste_pointer = Some(Box::new(pointer));
        }
    }

    pub(super) fn paste_click(&mut self, mut pointer: Box<Pointer>, mouse: MouseEvent) -> bool {
        let point = (mouse.column, mouse.row);
        let pressed = pointer.pressed.take();
        let source = pointer
            .labels
            .rows
            .iter()
            .find(|(rect, _)| rect.contains(point.into()));
        if !mouse.modifiers.is_empty()
            || !(mouse.kind == Down(Left) && pressed.is_none()
                || mouse.kind == Up(Left) && pressed == Some(point))
            || source.is_none()
        {
            // Motion and drag can skip a repaint, so keep the unarmed map.
            self.paste_pointer = Some(pointer);
            return false;
        }
        if !pointer.current(self)
            || !self.prompt_owner(pointer.tab.id).is_some_and(|row| {
                self.visible_copy_owner(&row) && self.foreground_owner_matches(&row)
            })
            || self
                .turn_runner
                .as_ref()
                .is_some_and(|runner| !self.same_tab_route(runner))
        {
            return true;
        }
        if mouse.kind == Down(Left) {
            pointer.pressed = Some(point);
            self.paste_pointer = Some(pointer);
        } else if let Some((_, span)) = source {
            if Guard::new(&self.runtime, &self.secret_store).is_ok_and(|guard| {
                guard.automatic(&zeroize::Zeroizing::new(self.state.composer.text()))
            }) {
                self.state.composer.open_paste(span);
            }
        }
        true
    }
}
