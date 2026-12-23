//! Only the unobscured, interactive frame can install pointer targets.
//! The capture holds IDs and cell coordinates, never titles or draft text.
use crate::tui::{
    display::{TranscriptDisplay, TAB_WIDTH_MIN},
    state::{AppState, Effect, TabAction},
    tabs::Identity,
    workspace::DirectoryId,
};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
struct Hit {
    cells: Rect,
    index: usize,
    owner: Identity,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Projection {
    area: Rect,
    viewport: Rect,
    width_limit: u16,
    owner: Uuid,
    epoch: u64,
    count: usize,
    view: TranscriptDisplay,
    hits: Vec<Hit>,
}

impl Projection {
    // Reserve the current marker, complete tab number, one status
    // character and the border even with a three-digit tab index.
    pub(super) fn minimum(count: usize) -> u16 {
        TAB_WIDTH_MIN.max(count.to_string().len() as u16 + 3)
    }

    pub(super) fn new(
        area: Rect,
        viewport: Rect,
        width_limit: u16,
        state: &AppState,
    ) -> Option<Self> {
        if !state.tab_pointer_ready() {
            return None;
        }
        Some(Self {
            area,
            viewport,
            width_limit,
            owner: state.session_id?,
            epoch: state.transcript_epoch,
            count: state.tabs.open.len(),
            view: state.view,
            hits: Vec::new(),
        })
    }

    pub(super) fn add(
        &mut self,
        index: usize,
        owner: Identity,
        column: usize,
        row: usize,
        width: usize,
    ) {
        if row >= usize::from(self.area.height)
            || width == 0
            || column.saturating_add(width) > usize::from(self.area.width)
        {
            return;
        }
        let cells = Rect::new(
            self.area.x.saturating_add(column as u16),
            self.area.y.saturating_add(row as u16),
            width as u16,
            1,
        );
        self.hits.push(Hit {
            cells,
            index,
            owner,
        });
    }

    fn current(&self, state: &AppState) -> bool {
        state.session_id == Some(self.owner)
            && self.epoch == state.transcript_epoch
            && state.view == self.view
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
    fn width_at(&self, point: Position) -> Option<u16> {
        let min = Self::minimum(self.count);
        if self.width_limit < min
            || !self.viewport.contains(point)
            || !(self.area.top()..self.area.bottom()).contains(&point.y)
        {
            return None;
        }
        Some((point.x.saturating_sub(self.area.x) + 1).clamp(min, self.width_limit))
    }

    fn hit(&self, event: MouseEvent) -> Option<Uuid> {
        let cell = Position::new(event.column, event.row);
        self.hits
            .iter()
            .find(|hit| hit.cells.contains(cell))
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

#[derive(Debug)]
struct Resize {
    profile: DirectoryId,
    target: Option<Position>,
}

// A wheel can advance several rows before the next frame is painted.
// Keep its desired top separate from the still-visible pointer targets.
#[derive(Debug, Clone, Copy)]
struct Column {
    area: Rect,
    viewport: Rect,
    owner: Uuid,
    epoch: u64,
    count: usize,
    index: usize,
    first: Identity,
}

impl Column {
    fn matches(self, map: &Projection) -> bool {
        map.width_limit > 0
            && self.area == map.area
            && self.viewport == map.viewport
            && self.owner == map.owner
            && self.epoch == map.epoch
            && self.count == map.count
    }
    fn painted(self, map: &Projection) -> bool {
        self.matches(map)
            && map
                .hits
                .first()
                .is_some_and(|h| h.index == self.index && h.owner == self.first)
    }
}

#[derive(Debug, Default)]
pub(in crate::tui) struct Pointer {
    column: Option<Column>,
    map: Option<Projection>,
    press: Option<Press>,
    resize: Option<Resize>,
}

impl Pointer {
    pub(in crate::tui) fn clear(&mut self) {
        *self = Self::default();
    }
    // An edit invalidates every mouse target. Keep the independent tab
    // position only while the same column, chat and rows still fit.
    pub(in crate::tui) fn invalidate_hits(&mut self) {
        self.map = None;
        self.press = None;
        self.resize = None;
    }
    pub(in crate::tui) fn has_column(&self) -> bool {
        self.map.as_ref().is_some_and(|map| map.width_limit > 0)
    }
    pub(in crate::tui) fn moved_screen(&self, size: ratatui::layout::Size) -> bool {
        self.map
            .as_ref()
            .is_some_and(|map| map.viewport.as_size() != size)
    }
    pub(in crate::tui) fn awaiting_column(&self) -> bool {
        self.column
            .zip(self.map.as_ref())
            .is_some_and(|(column, map)| !column.painted(map))
    }

    pub(super) fn start(&self, map: &Projection, state: &AppState, rows: usize) -> Option<usize> {
        let column = self.column?;
        (column.matches(map)
            && column.index <= map.count.saturating_sub(rows)
            && state.tabs.open.get(column.index)?.identity() == column.first)
            .then_some(column.index)
    }

    pub(super) fn bind(&mut self, map: Option<Projection>) {
        self.column = self
            .column
            .filter(|column| map.as_ref().is_some_and(|map| column.painted(map)));
        if self.map != map {
            self.press = None;
            self.resize = None;
        }
        self.map = map;
    }
    pub(super) fn preview(&self, projection: &Projection) -> Option<u16> {
        let resize = self.resize.as_ref()?;
        if self.map.as_ref() != Some(projection) {
            return None;
        }
        resize
            .target
            .map_or(Some(projection.area.width + 1), |point| {
                projection.width_at(point)
            })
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

    /// Own wheel events throughout the painted vertical column, even at a
    /// boundary. Do not fall through to chat scrolling or start a tab action.
    pub(in crate::tui) fn scroll_tab_column(&mut self, event: MouseEvent) -> Option<bool> {
        if !self.tab_pointer_ready() {
            return None;
        }
        let map = self.tab_pointer.map.as_ref()?;
        let point = Position::new(event.column, event.row);
        if map.width_limit == 0
            || !(map.area.contains(point)
                || (point.x == map.area.right() && map.width_at(point).is_some()))
        {
            return None;
        }
        let up = match event.kind {
            MouseEventKind::ScrollUp => true,
            MouseEventKind::ScrollDown => false,
            _ => return None,
        };
        if !map.current(self) {
            self.tab_pointer.clear();
            return Some(true);
        }
        let cancel = self.tab_pointer.press.is_some() || self.tab_pointer.resize.is_some();
        self.tab_pointer.press = None;
        self.tab_pointer.resize = None;
        let visible = map.hits.len();
        if !event.modifiers.is_empty() || visible == 0 || visible >= map.count {
            return Some(cancel);
        }
        let start = self
            .tab_pointer
            .start(map, self, visible)
            .unwrap_or(map.hits[0].index);
        let index = if up {
            start.saturating_sub(1)
        } else {
            (start + 1).min(map.count - visible)
        };
        if index == start {
            return Some(cancel);
        }
        self.tab_pointer.column = Some(Column {
            area: map.area,
            viewport: map.viewport,
            owner: map.owner,
            epoch: map.epoch,
            count: map.count,
            index,
            first: self.tabs.open[index].identity(),
        });
        Some(true)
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
        if self.tab_pointer.awaiting_column() {
            return Some(Vec::new());
        }
        let point = Position::new(event.column, event.row);
        if let Some(mut resize) = self.tab_pointer.resize.take() {
            // Keep the geometry frozen while previewing the new width.
            // Reflow and persist only a matching release after a drag.
            if event.modifiers.is_empty() {
                if let Some(width) = map.width_at(point) {
                    match event.kind {
                        MouseEventKind::Drag(MouseButton::Left) => {
                            resize.target = Some(point);
                            self.tab_pointer.resize = Some(resize);
                        }
                        MouseEventKind::Up(MouseButton::Left)
                            if resize.target == Some(point)
                                && width != map.area.width + 1
                                && profile() == Some(resize.profile) =>
                        {
                            self.view.tab_width = width;
                            self.tab_pointer.clear();
                            self.reanchor_view();
                        }
                        _ => {}
                    }
                }
            }
            return Some(Vec::new());
        }
        if event.kind == MouseEventKind::Down(MouseButton::Left)
            && event.modifiers.is_empty()
            && event.column == map.area.right()
            && map.width_at(point).is_some()
        {
            self.tab_pointer.press = None;
            self.tab_pointer.resize = profile().map(|profile| Resize {
                profile,
                target: None,
            });
            return Some(Vec::new());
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
