//! A click may open one folded range in the private composer. A wheel
//! moves its caret. Neither target retains text or issues a command.

use super::{attachment_pointer::Attachments, composer_pointer::Grid, Guard, Host};
use crate::tui::{state::AppState, tabs::Identity};
use crossterm::event::{
    MouseButton::Left,
    MouseEvent,
    MouseEventKind::{Down, ScrollDown, Up},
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
    pressed: Option<(u16, u16)>,
}

pub(super) fn eligible(state: &AppState) -> bool {
    state.view.mouse_capture && active(state)
}

pub(super) fn active(state: &AppState) -> bool {
    state.overlay.is_none()
        && state.prompt_available()
        && !state.terminals.focused()
        && state.worker_parent.is_none()
        && !state.directory_blurred
        && !state.leader_pending()
        && !state.selection.active()
        && state.status_location().is_none()
        && state.restored_review().is_none()
        && !state.quit_armed
        && !state.debug.panel
        && !state.clipboard_barrier
        && !state.picker_barrier
        && !state.history_barrier
}

impl Labels {
    fn revision(state: &AppState) -> Option<Weak<()>> {
        if !eligible(state) || !state.view.paste_summary {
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
            pressed: None,
        })
    }

    fn current(&self, state: &AppState) -> bool {
        self.cursor == state.composer.cursor()
            && Self::revision(state).is_some_and(|revision| self.revision.ptr_eq(&revision))
    }
}

#[derive(Debug)]
pub(in crate::tui) struct Targets {
    paste: Option<Labels>,
    wheel: Option<Wheel>,
    grid: Option<Grid>,
    attachments: Option<Attachments>,
}

impl Targets {
    pub(in crate::tui) fn painted(
        state: &AppState,
        area: Rect,
        multiline: bool,
        paste: Option<Labels>,
        grid: Option<Grid>,
        attachments: Option<Attachments>,
    ) -> Option<Box<Self>> {
        let wheel =
            if multiline && eligible(state) && state.composer_width == usize::from(area.width) {
                state.composer.wheel_caret().map(|caret| Wheel {
                    area,
                    revision: state.composer.projection_revision(),
                    caret,
                    right: state.composer.attachment_right(),
                    batch: state.pending_files.batch_id(),
                    projected: state.inline_attachments(state.composer_width),
                    mini: state.mini_replay,
                    quiet: state.mini_quiet,
                    summary: state.view.paste_summary,
                })
            } else {
                None
            };
        (paste.is_some() || wheel.is_some() || grid.is_some() || attachments.is_some()).then(|| {
            Box::new(Self {
                paste,
                wheel,
                grid,
                attachments,
            })
        })
    }
}

#[derive(Debug)]
pub(super) struct Wheel {
    area: Rect,
    revision: Weak<()>,
    caret: (usize, bool, Option<usize>),
    right: usize,
    batch: uuid::Uuid,
    projected: bool,
    mini: Option<usize>,
    quiet: bool,
    summary: bool,
}

impl Wheel {
    fn current(&self, state: &AppState) -> bool {
        eligible(state)
            && self.mini == state.mini_replay
            && self.quiet == state.mini_quiet
            && self.summary == state.view.paste_summary
            && state.composer_width == usize::from(self.area.width)
            && state.composer.wheel_caret() == Some(self.caret)
            && state.composer.attachment_right() == self.right
            && state.pending_files.batch_id() == self.batch
            && state.inline_attachments(state.composer_width) == self.projected
            && self.revision.ptr_eq(&state.composer.projection_revision())
    }
}

#[derive(Debug)]
pub(in crate::tui) struct Pointer<T = Labels> {
    pub(super) screen: Size,
    pub(super) labels: T,
    pub(super) tab: Identity,
    owner: Weak<()>,
    sequence: u64,
    job: Option<u64>,
    epoch: u64,
}

impl<T> Pointer<T> {
    pub(super) fn bind(host: &Host, screen: Size, labels: T) -> Option<Box<Self>> {
        let tab = host.state.tabs.find(host.session_id)?;
        let pointer = Self {
            screen,
            labels,
            tab: tab.identity(),
            owner: Arc::downgrade(&host.checkout_owner),
            sequence: host.job_seq,
            job: host.active_job,
            epoch: host.state.transcript_epoch,
        };
        pointer.current(host).then(|| Box::new(pointer))
    }

    pub(super) fn current(&self, host: &Host) -> bool {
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
    }
}

impl Host {
    pub(super) fn paint_paste_labels(&mut self, screen: Size) {
        let prior = self.paste_pointer.take();
        self.prompt_wheel = None;
        let Some(targets) = self.state.composer_targets.take() else {
            self.state.composer_pointer = None;
            self.attachment_pointer = None;
            return;
        };
        self.paint_attachment_pointer(screen, targets.attachments);
        self.paint_composer_grid(screen, targets.grid);
        self.prompt_wheel = targets
            .wheel
            .and_then(|wheel| Pointer::bind(self, screen, wheel));
        let Some(labels) = targets.paste else {
            return;
        };
        if let Some(prior) = prior.filter(|p| {
            p.screen == screen
                && p.labels.area == labels.area
                && p.labels.rows == labels.rows
                && p.current(self)
                && p.labels.current(&self.state)
        }) {
            self.paste_pointer = Some(prior);
            return;
        }
        if labels.current(&self.state) {
            self.paste_pointer = Pointer::bind(self, screen, labels);
        }
    }

    pub(super) fn scroll_prompt(
        &mut self,
        mut pointer: Box<Pointer<Wheel>>,
        mouse: MouseEvent,
    ) -> bool {
        if !pointer
            .labels
            .area
            .contains((mouse.column, mouse.row).into())
        {
            return false;
        }
        if !mouse.modifiers.is_empty()
            || !pointer.current(self)
            || !pointer.labels.current(&self.state)
            || !self.wheel_owner(pointer.tab.id)
        {
            return true;
        }
        self.state.wheel_prompt(mouse.kind == ScrollDown);
        // A trackpad can queue several notches before the next draw. Keep
        // only our own caret motion, never a changed draft or a click target.
        if let Some(caret) = self.state.composer.wheel_caret() {
            pointer.labels.caret = caret;
            pointer.labels.right = self.state.composer.attachment_right();
            self.prompt_wheel = Some(pointer);
        }
        true
    }

    pub(super) fn wheel_owner(&self, id: uuid::Uuid) -> bool {
        // Recheck the unarchived owner without waiting behind a concurrent
        // write. This interaction never needs history or a model request.
        self.active_agent == self.state.active_agent
            && self.runner.config().session_id == id
            && self.runner.config().workspace_root == self.runtime.workspace_root
            && self.workspace_identity_matches()
            && self.turn_runner.as_ref().is_none_or(|runner| {
                !runner.is_cancelled()
                    && runner.config().session_id == id
                    && self.same_tab_route(runner)
            })
            && self
                .runtime
                .repository
                .try_primary_chat_pair(id, self.active_agent.as_deref(), id)
                .is_ok_and(|pair| {
                    pair.is_some_and(|(row, _)| {
                        row.workspace_path == self.runtime.workspace_key
                            && row.mode == self.state.mode
                            && row.model_id == self.state.model_id
                            && self.state.tabs.find(id).is_some_and(|tab| tab.owns(&row))
                    })
                })
    }

    pub(super) fn paste_click(&mut self, mut pointer: Box<Pointer>, mouse: MouseEvent) -> bool {
        let point = (mouse.column, mouse.row);
        let pressed = pointer.labels.pressed.take();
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
            || !pointer.labels.current(&self.state)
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
            pointer.labels.pressed = Some(point);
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
