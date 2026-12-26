//! Only complete, visible primary rows can receive a gesture. Keep cell
//! coordinates and identity stamps here, never labels, filters or drafts.
use crate::tui::{
    display::TranscriptDisplay,
    state::{AppState, Overlay},
    tabs::Tab,
};
use ratatui::layout::{Position, Rect, Size};
use std::ops::Range;
use uuid::Uuid;

pub(in crate::tui) struct Frame {
    pub(in crate::tui) screen: Size,
    view: TranscriptDisplay,
    visible: Range<usize>,
    stamp: u64,
    rows: Vec<(Rect, Uuid)>,
    pub(in crate::tui) pressed: Option<(Position, (i64, u64))>,
    scroll: Option<usize>,
}

impl Frame {
    pub(super) fn capture(
        state: &AppState,
        screen: Size,
        visible: Range<usize>,
    ) -> Option<Box<Self>> {
        let stamp = state.picker_stamp(visible.clone())?;
        Some(Box::new(Self {
            screen,
            view: state.view,
            visible,
            stamp,
            rows: Vec::new(),
            pressed: None,
            scroll: None,
        }))
    }

    pub(super) fn add(&mut self, tab: &Tab, inner: Rect, line: usize, width: usize) {
        if tab.parent.is_none()
            && !tab.id.is_nil()
            && tab.title != "Private chat"
            && tab.title.len() <= 4096
            && width <= usize::from(inner.width)
            && line < usize::from(inner.height)
        {
            self.rows.push((
                Rect::new(inner.x, inner.y + line as u16, width as u16, 1),
                tab.id,
            ));
        }
    }

    pub(in crate::tui) fn current(&self, state: &AppState) -> bool {
        self.view == state.view && state.picker_stamp(self.visible.clone()) == Some(self.stamp)
    }

    pub(in crate::tui) fn hit(&self, point: Position) -> Option<Uuid> {
        let (_, id) = self.rows.iter().find(|(cells, _)| cells.contains(point))?;
        Some(*id)
    }

    pub(super) fn all_clickable(&self) -> bool {
        !self.rows.is_empty() && self.visible.len() == self.rows.len()
    }

    pub(super) fn keep_press(&mut self, previous: Option<Box<Self>>) {
        if let Some(old) = previous.filter(|old| {
            old.screen == self.screen
                && old.view == self.view
                && old.stamp == self.stamp
                && old.rows == self.rows
        }) {
            self.pressed = old.pressed;
        }
    }

    pub(in crate::tui) fn waiting(&self) -> bool {
        self.pressed.is_some() || self.scroll.is_some()
    }

    // Wheel bursts use the last displayed rows throughout. A pending move
    // can never authorize a click or a shortcut before the new paint.
    pub(in crate::tui) fn wheel(&mut self, state: &AppState, up: bool) {
        if let Overlay::Tabs {
            selected, matches, ..
        } = &state.overlay
        {
            let index = self.scroll.unwrap_or(*selected);
            self.scroll = Some(if up {
                index.saturating_sub(1)
            } else {
                (index + 1).min(matches.len().saturating_sub(1))
            });
        }
    }

    pub(super) fn apply_wheel(&self, state: &mut AppState, screen: Size) {
        let Some(next) = self
            .scroll
            .filter(|_| screen == self.screen && self.current(state))
        else {
            return;
        };
        if let Overlay::Tabs { selected, .. } = &mut state.overlay {
            *selected = next;
        }
    }
}
