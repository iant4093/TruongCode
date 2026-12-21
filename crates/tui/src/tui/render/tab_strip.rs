//! Only the unobscured, interactive frame can install pointer targets.
//! The capture holds IDs and cell coordinates, never titles or draft text.
use crate::tui::{
    state::{AppState, Effect, TabAction},
    tabs::Identity,
    workspace::DirectoryId,
};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use std::ops::Range;
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
struct Hit {
    columns: Range<u16>,
    index: usize,
    owner: Identity,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Projection {
    area: Rect,
    owner: Uuid,
    epoch: u64,
    count: usize,
    hits: Vec<Hit>,
}

impl Projection {
    pub(super) fn new(area: Rect, state: &AppState) -> Option<Self> {
        if !state.tab_pointer_ready() {
            return None;
        }
        Some(Self {
            area,
            owner: state.session_id?,
            epoch: state.transcript_epoch,
            count: state.tabs.open.len(),
            hits: Vec::new(),
        })
    }

    pub(super) fn add(&mut self, index: usize, owner: Identity, offset: usize, width: usize) {
        let Some(limit) = offset
            .checked_add(width)
            .filter(|&end| end <= usize::from(self.area.width))
        else {
            return;
        };
        let start = self.area.x.saturating_add(offset as u16);
        let end = self.area.x.saturating_add(limit as u16);
        self.hits.push(Hit {
            columns: start..end,
            index,
            owner,
        });
    }

    fn current(&self, state: &AppState) -> bool {
        state.session_id == Some(self.owner)
            && self.epoch == state.transcript_epoch
            && state.view.tabs_visible(self.count)
            && state.tabs.open.len() == self.count
            && self.hits.iter().all(|hit| {
                state
                    .tabs
                    .open
                    .get(hit.index)
                    .is_some_and(|tab| tab.identity() == hit.owner)
            })
    }
    fn hit(&self, event: MouseEvent) -> Option<Uuid> {
        if event.row != self.area.y {
            return None;
        }
        self.hits
            .iter()
            .find(|hit| hit.columns.contains(&event.column))
            .map(|hit| hit.owner.id)
    }
}

#[derive(Debug)]
struct Press {
    button: MouseButton,
    profile: DirectoryId,
    source: Uuid,
    drag: Option<Uuid>,
}

#[derive(Debug, Default)]
pub(in crate::tui) struct Pointer {
    map: Option<Projection>,
    press: Option<Press>,
}

impl Pointer {
    pub(in crate::tui) fn clear(&mut self) {
        *self = Self::default();
    }
    pub(super) fn bind(&mut self, map: Option<Projection>) {
        if self.map != map {
            self.press = None;
        }
        self.map = map;
    }
    pub(super) fn highlighted(&self, id: Uuid) -> bool {
        self.press
            .as_ref()
            .is_some_and(|press| press.drag.unwrap_or(press.source) == id)
    }
}

impl AppState {
    pub(in crate::tui) fn tab_pointer_ready(&self) -> bool {
        self.view.mouse_capture
            && !self.leader_pending()
            && self.mini_replay.is_none()
            && self.overlay.is_none()
            && self.tab_switch_ready()
    }

    // None passes through to the scrollbar. Some consumes the gesture.
    // A release away from the last drag target cannot change focus or order.
    pub(in crate::tui) fn tab_mouse(
        &mut self,
        event: MouseEvent,
        profile: impl FnOnce() -> Option<DirectoryId>,
    ) -> Option<Vec<Effect>> {
        let map = self.tab_pointer.map.as_ref()?;
        if !map.current(self) || !self.tab_pointer_ready() {
            self.tab_pointer.clear();
            return None;
        }
        let id = map.hit(event);
        let pointer = &mut self.tab_pointer;
        if !event.modifiers.is_empty() {
            return pointer.press.take().map(|_| Vec::new());
        }
        let action = match event.kind {
            MouseEventKind::Down(button) => {
                pointer.press = None;
                pointer.press = Some(Press {
                    button,
                    source: id?,
                    profile: profile()?,
                    drag: None,
                });
                return Some(Vec::new());
            }
            MouseEventKind::Drag(button) => {
                let mut press = pointer.press.take()?;
                if button == MouseButton::Left && press.button == button && id.is_some() {
                    press.drag = id;
                    pointer.press = Some(press);
                }
                return Some(Vec::new());
            }
            MouseEventKind::Up(button) => {
                let press = pointer.press.take()?;
                if press.button != button
                    || id != Some(press.drag.unwrap_or(press.source))
                    || profile() != Some(press.profile)
                {
                    return Some(Vec::new());
                }
                let id = press.source;
                match (button, press.drag) {
                    (MouseButton::Left, Some(anchor)) if anchor != id => TabAction::Move {
                        id,
                        anchor,
                        query: None,
                    },
                    (_, Some(_)) => return Some(Vec::new()),
                    (MouseButton::Left, None) => TabAction::Select(id),
                    (MouseButton::Middle, None) => TabAction::Close(id),
                    (MouseButton::Right, None) => TabAction::Inspect(id),
                }
            }
            MouseEventKind::Moved => return None,
            _ => return pointer.press.take().map(|_| Vec::new()),
        };
        pointer.clear();
        Some(self.tab_request(action, false))
    }
}
