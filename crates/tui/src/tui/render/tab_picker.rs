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

#[derive(PartialEq)]
enum Stamp {
    Tabs(u64),
    Sessions(u64),
    Workspaces(u64),
}

impl Stamp {
    fn capture(state: &AppState, visible: Range<usize>) -> Option<Self> {
        match state.overlay {
            Overlay::Tabs { .. } => state.picker_stamp(visible).map(Self::Tabs),
            Overlay::Sessions { .. } => {
                super::session_pointer::stamp(state, visible).map(Self::Sessions)
            }
            Overlay::Workspaces(_) => {
                super::workspace_pointer::stamp(state, visible).map(Self::Workspaces)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Row {
    Chat(Uuid),
    Workspace(usize),
}

pub(in crate::tui) struct Frame {
    pub(in crate::tui) screen: Size,
    view: TranscriptDisplay,
    visible: Range<usize>,
    stamp: Stamp,
    rows: Vec<(Rect, Row)>,
    pub(in crate::tui) pressed: Option<(Position, (i64, u64))>,
    pub(super) workspace_press: Option<Position>,
    scroll: Option<usize>,
}

impl Frame {
    pub(super) fn capture(
        state: &AppState,
        screen: Size,
        visible: Range<usize>,
    ) -> Option<Box<Self>> {
        let stamp = Stamp::capture(state, visible.clone())?;
        Some(Box::new(Self {
            screen,
            view: state.view,
            visible,
            stamp,
            rows: Vec::new(),
            pressed: None,
            workspace_press: None,
            scroll: None,
        }))
    }

    pub(super) fn add(&mut self, tab: &Tab, inner: Rect, line: usize, width: usize) {
        if tab.parent.is_none()
            && !tab.id.is_nil()
            && tab.title != "Private chat"
            && tab.title.len() <= 4096
        {
            self.add_row(tab.id, inner, line, width);
        }
    }

    pub(super) fn add_row(&mut self, id: Uuid, inner: Rect, line: usize, width: usize) {
        self.add_hit(Row::Chat(id), inner, line, width);
    }

    pub(super) fn add_workspace(&mut self, index: usize, inner: Rect, line: usize, title: &str) {
        if self.visible.contains(&index) && crate::tui::sessions::plain_filter(title, 4096) {
            self.add_hit(
                Row::Workspace(index),
                inner,
                line,
                ratatui::text::Span::raw(title.trim_end()).width(),
            );
        }
    }

    fn add_hit(&mut self, row: Row, inner: Rect, line: usize, width: usize) {
        if width <= usize::from(inner.width) && line < usize::from(inner.height) {
            self.rows.push((
                Rect::new(inner.x, inner.y + line as u16, width as u16, 1),
                row,
            ));
        }
    }

    pub(in crate::tui) fn current(&self, state: &AppState) -> bool {
        self.view == state.view
            && Stamp::capture(state, self.visible.clone()).as_ref() == Some(&self.stamp)
    }

    pub(in crate::tui) fn hit(&self, point: Position) -> Option<Uuid> {
        let (_, Row::Chat(id)) = self.rows.iter().find(|(cells, _)| cells.contains(point))? else {
            return None;
        };
        Some(*id)
    }

    pub(super) fn workspace_hit(&self, point: Position) -> Option<usize> {
        let (_, Row::Workspace(index)) =
            self.rows.iter().find(|(cells, _)| cells.contains(point))?
        else {
            return None;
        };
        Some(*index)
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
            self.workspace_press = old.workspace_press;
        }
    }

    pub(in crate::tui) fn waiting(&self) -> bool {
        self.pressed.is_some() || self.workspace_press.is_some() || self.scroll.is_some()
    }

    // Wheel bursts use the last displayed rows throughout. A pending move
    // can never authorize a click or a shortcut before the new paint.
    pub(in crate::tui) fn wheel(&mut self, state: &AppState, up: bool) {
        let (selected, count) = match &state.overlay {
            Overlay::Tabs {
                selected, matches, ..
            } => (*selected, matches.len()),
            Overlay::Sessions {
                selected, matches, ..
            } => (*selected, matches.len()),
            Overlay::Workspaces(menu) => (menu.selected, menu.matches.len()),
            _ => return,
        };
        let index = self.scroll.unwrap_or(selected);
        self.scroll = Some(if up {
            index.saturating_sub(1)
        } else {
            (index + 1).min(count.saturating_sub(1))
        });
    }

    pub(super) fn apply_wheel(&self, state: &mut AppState, screen: Size) {
        let Some(next) = self
            .scroll
            .filter(|_| screen == self.screen && self.current(state))
        else {
            return;
        };
        if let Overlay::Tabs { selected, .. } | Overlay::Sessions { selected, .. } =
            &mut state.overlay
        {
            *selected = next;
        } else if let Overlay::Workspaces(menu) = &mut state.overlay {
            menu.invalidate();
            menu.selected = next;
        }
    }
}
