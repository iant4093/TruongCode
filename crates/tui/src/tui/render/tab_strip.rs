//! Only the unobscured, interactive frame can install pointer targets.
//! The capture holds IDs and cell coordinates, never titles or draft text.
use crate::tui::{
    display::{TranscriptDisplay, TAB_WIDTH_MIN},
    state::{AppState, Effect, TabAction},
    tabs::{Identity, Tab},
    workspace::DirectoryId,
};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use std::time::{Duration, Instant};
use uuid::Uuid;

// Bind a preview or new-chat button to its painted label. Retain neither
// the text nor a diagnostic representation of its change detector.
#[derive(PartialEq, Eq)]
struct LabelStamp(u64);

impl std::fmt::Debug for LabelStamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LabelStamp")
    }
}

impl LabelStamp {
    fn capture(tab: &Tab) -> Option<Self> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        if tab.parent.is_some() || tab.title.len() > 4096 || tab.title == "Private chat" {
            return None;
        }
        let mut stamp = DefaultHasher::new();
        tab.title.hash(&mut stamp);
        Some(Self(stamp.finish()))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Hit {
    cells: Rect,
    index: usize,
    owner: Identity,
    label: Option<LabelStamp>,
    clipped: bool,
}

// Both layouts reserve a trailing space. Keep ordinary title clicks,
// compact rails, hidden tabs and the resize border outside this target.
impl Hit {
    fn close_cell(&self) -> Option<Position> {
        (self.label.is_some() && self.cells.width >= 12)
            .then(|| Position::new(self.cells.right() - 1, self.cells.y))
    }
}

#[derive(Debug)]
struct CloseMark {
    slot: usize,
    painted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::tui) enum Button {
    New,
    Closed,
    Search,
    Close(Uuid),
}

#[derive(Debug)]
pub(in crate::tui) struct ButtonPress {
    point: Position,
    pub(in crate::tui) button: Button,
    revision: Option<(i64, u64)>,
}

impl ButtonPress {
    pub(in crate::tui) fn reviewed(
        mut self,
        state: &mut AppState,
        revision: (i64, u64),
    ) -> Option<Effect> {
        let Some(start) = self.revision else {
            self.revision = Some(revision);
            state.tab_pointer.button_press = Some(self);
            return None;
        };
        if start != revision {
            return None;
        }
        state.tab_pointer.clear();
        state.suppress_repeat = true;
        let action = match self.button {
            Button::New => return Some(Effect::NewSession),
            Button::Search => return Some(Effect::OpenSessions),
            Button::Closed => TabAction::Closed {
                query: String::new(),
                focus: None,
            },
            Button::Close(id) => TabAction::Close(id),
        };
        Some(Effect::Tab {
            session: state.session_id?,
            action,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Earlier,
    Later,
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
    button_owner: Option<LabelStamp>,
    add: Option<Rect>,
    search: Option<Rect>,
    previous: Option<Rect>,
    next: Option<Rect>,
}

impl Projection {
    fn compact(&self) -> bool {
        self.width_limit > 0
            && self.area.width.saturating_add(1) < crate::tui::display::TAB_WIDTH_NAMES
    }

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
            button_owner: state.tab_button_owner(),
            add: None,
            search: None,
            previous: None,
            next: None,
        })
    }

    pub(super) fn add(
        &mut self,
        index: usize,
        tab: &Tab,
        column: usize,
        row: usize,
        width: usize,
        clipped: bool,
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
        // A numbered row has no visible title. Request its normal checked
        // hover only when this terminal opted in to compact previews.
        let clipped = clipped || (self.compact() && self.view.compact_tab_preview);
        self.hits.push(Hit {
            cells,
            index,
            owner: tab.identity(),
            clipped,
            label: if clipped || (self.button_owner.is_some() && width >= 12) {
                LabelStamp::capture(tab)
            } else {
                None
            },
        });
    }

    pub(super) fn add_button(&mut self, x: usize, y: usize) -> Option<&'static str> {
        self.button_owner.as_ref()?;
        let room = usize::from(self.area.width).checked_sub(x)?;
        if room < 3 || y >= usize::from(self.area.height) || self.hits.len() != self.count {
            return None;
        }
        let text = if self.width_limit > 0 && room >= 12 {
            " + New chat "
        } else {
            " + "
        };
        self.add = Some(Rect::new(
            self.area.x + x as u16,
            self.area.y + y as u16,
            text.len() as u16,
            1,
        ));
        Some(text)
    }

    // Search consumes only spare cells, never part of a title, count,
    // resize border or the existing new-chat button.
    pub(super) fn search_button(&mut self, after: usize) -> Option<&'static str> {
        self.button_owner.as_ref()?;
        let x = after.checked_add(1)?;
        let room = usize::from(self.area.width).checked_sub(x)?;
        let text = ["Search chats", "Search"]
            .into_iter()
            .find(|text| text.len() <= room)?;
        if self.area.height == 0 {
            return None;
        }
        self.search = Some(Rect::new(
            self.area.x + x as u16,
            self.area.y,
            text.len() as u16,
            1,
        ));
        Some(text)
    }

    // Register only a complete painted arrow and count. Its padding and
    // any spare cells remain inert, as do the vertical column's labels.
    pub(super) fn overflow(&mut self, column: usize, width: usize, previous: bool) {
        if self.width_limit > 0
            || self.area.height == 0
            || width == 0
            || column.saturating_add(width) > usize::from(self.area.width)
        {
            return;
        }
        let rect = Rect::new(self.area.x + column as u16, self.area.y, width as u16, 1);
        if previous {
            self.previous = Some(rect);
        } else {
            self.next = Some(rect);
        }
    }

    fn scrollable(&self) -> bool {
        self.width_limit > 0 || self.previous.is_some() || self.next.is_some()
    }

    fn indicator(&self, point: Position) -> Option<Direction> {
        if self.previous.is_some_and(|cells| cells.contains(point)) {
            Some(Direction::Earlier)
        } else if self.next.is_some_and(|cells| cells.contains(point)) {
            Some(Direction::Later)
        } else {
            None
        }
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

    fn accepts_drag(&self, state: &AppState, event: MouseEvent) -> bool {
        if !event.modifiers.is_empty() {
            return false;
        }
        match event.kind {
            MouseEventKind::Drag(MouseButton::Left) => true,
            // Check for title changes since the last paint on release only.
            MouseEventKind::Up(MouseButton::Left) => self.hits.iter().all(|hit| {
                hit.label.as_ref().is_none_or(|stamp| {
                    state
                        .tabs
                        .open
                        .get(hit.index)
                        .and_then(LabelStamp::capture)
                        .as_ref()
                        == Some(stamp)
                })
            }),
            _ => false,
        }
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

// Moving within a single label does not restart its timer. A rejected
// preview remains inert until the pointer leaves or the map changes.
#[derive(Debug)]
struct Hover {
    slot: usize,
    due: Option<Instant>,
    visible: bool,
    compact_revision: Option<(i64, u64)>,
    motion: Option<Motion>,
}

const PREVIEW: Duration = Duration::from_millis(220);
const MARQUEE: Duration = Duration::from_millis(600);
const STEP: Duration = Duration::from_millis(80);

// A single pass through the title and separator, with no retained text
// and no polling once the original clipped label is restored.
#[derive(Debug)]
struct Motion {
    due: Instant,
    offset: usize,
    reviewed: Option<((i64, u64), usize)>,
}

// A wheel can advance several tabs before the next frame is painted.
// Keep its desired top separate from the still-visible pointer targets.
#[derive(Debug, Clone, Copy)]
struct Window {
    vertical: bool,
    area: Rect,
    viewport: Rect,
    owner: Uuid,
    epoch: u64,
    count: usize,
    index: usize,
    first: Identity,
}

impl Window {
    fn matches(self, map: &Projection) -> bool {
        self.vertical == (map.width_limit > 0)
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
    // Retain the painted area until redraw so an input burst cannot hit
    // the transcript even after the first event dismisses the title.
    pub(super) tooltip: Option<Rect>,
    window: Option<Window>,
    scroll_pending: bool,
    indicator_press: Option<(Position, Direction)>,
    map: Option<Projection>,
    press: Option<Press>,
    pub(in crate::tui) button_press: Option<ButtonPress>,
    hidden_search: bool,
    close: Option<CloseMark>,
    resize: Option<Resize>,
    hover: Option<Hover>,
}

impl Pointer {
    pub(in crate::tui) fn clear(&mut self) {
        *self = Self::default();
    }
    // An edit invalidates every mouse target. Keep the independent tab
    // position only while the same strip, chat and labels still fit.
    pub(in crate::tui) fn invalidate_hits(&mut self) {
        self.map = None;
        self.indicator_press = None;
        self.press = None;
        self.button_press = None;
        self.close = None;
        self.resize = None;
        self.hover = None;
    }
    pub(in crate::tui) fn captures_tab_scroll(&self) -> bool {
        self.map.as_ref().is_some_and(Projection::scrollable)
    }
    pub(in crate::tui) fn moved_screen(&self, size: ratatui::layout::Size) -> bool {
        self.map
            .as_ref()
            .is_some_and(|map| map.viewport.as_size() != size)
    }
    pub(in crate::tui) fn awaiting_scroll(&self) -> bool {
        self.scroll_pending
    }

    pub(super) fn start(&self, map: &Projection, state: &AppState, rows: usize) -> Option<usize> {
        let window = self.window?;
        (window.matches(map)
            && window.index <= map.count.saturating_sub(rows)
            && state.tabs.open.get(window.index)?.identity() == window.first)
            .then_some(window.index)
    }

    pub(super) fn bind(&mut self, map: Option<Projection>) {
        self.scroll_pending = false;
        // Width previews replace the vertical header without changing the
        // resize hit map. Its old search label is inert until painted again.
        self.hidden_search = map
            .as_ref()
            .is_some_and(|map| map.search.is_some() && self.preview(map).is_some());
        self.window = self
            .window
            .filter(|window| map.as_ref().is_some_and(|map| window.painted(map)));
        if self.map != map {
            self.indicator_press = None;
            self.press = None;
            self.button_press = None;
            self.close = None;
            self.resize = None;
            self.hover = None;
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
        self.press.as_ref().is_some_and(|press| press.source == id)
    }

    fn dragging(&self) -> bool {
        self.press
            .as_ref()
            .is_some_and(|press| press.drag.is_some())
    }

    // Rotate only this frame's finished labels, including their original
    // shortcut numbers and attention marks. The hit map keeps the committed
    // order so the same pointer position always means the same destination.
    pub(super) fn preview_order<T>(&self, map: &Projection, labels: &mut [T]) {
        let Some(press) = &self.press else {
            return;
        };
        let Some(target) = press.drag.filter(|&id| id != press.source) else {
            return;
        };
        if self.map.as_ref() != Some(map)
            || labels.len() != map.hits.len()
            || !map.hits.windows(2).all(|pair| {
                pair[0].cells.width == pair[1].cells.width && pair[0].index + 1 == pair[1].index
            })
        {
            return;
        }
        let slot = |id| map.hits.iter().position(|hit| hit.owner.id == id);
        let (Some(from), Some(to)) = (slot(press.source), slot(target)) else {
            return;
        };
        if from < to {
            labels[from..=to].rotate_left(1);
        } else {
            labels[to..=from].rotate_right(1);
        }
    }

    pub(in crate::tui) fn leave(&mut self) -> bool {
        let close = self.close.take().is_some_and(|close| close.painted);
        self.leave_title() || close
    }

    pub(in crate::tui) fn leave_title(&mut self) -> bool {
        self.hover.take().is_some_and(|hover| hover.visible)
    }

    pub(in crate::tui) fn awaiting_control(&self) -> bool {
        self.close.as_ref().is_some_and(|mark| !mark.painted)
            || (self.hidden_search && self.resize.is_none())
    }

    pub(super) fn paint_close(&mut self, frame: &mut ratatui::Frame) {
        use ratatui::style::{Modifier, Style};
        let Some(mut mark) = self.close.take() else {
            return;
        };
        let Some(point) = self
            .map
            .as_ref()
            .and_then(|map| map.hits.get(mark.slot))
            .and_then(Hit::close_cell)
        else {
            return;
        };
        let Some(cell) = frame.buffer_mut().cell_mut(point) else {
            return;
        };
        if cell.symbol() == " " {
            cell.set_symbol("✕")
                .set_style(Style::new().add_modifier(Modifier::BOLD | Modifier::REVERSED));
            mark.painted = true;
            self.close = Some(mark);
        }
    }

    pub(in crate::tui) fn hover_deadline(&self) -> Option<Instant> {
        self.hover.as_ref()?.due
    }

    pub(in crate::tui) fn compact(&self) -> bool {
        self.map.as_ref().is_some_and(Projection::compact)
    }

    pub(in crate::tui) fn covers_preview(&self, event: MouseEvent) -> bool {
        self.tooltip
            .is_some_and(|area| area.contains(Position::new(event.column, event.row)))
    }

    // The rail shares exactly the transcript's height. Clamp above its
    // last row to leave the status and composer uncovered.
    pub(super) fn compact_target(&self, state: &AppState) -> Option<(usize, Rect)> {
        let map = self.map.as_ref()?;
        let hover = self.hover.as_ref()?;
        if !hover.visible || !map.compact() || map.area.height < 4 {
            return None;
        }
        let (index, _) = state.hovered_tab()?;
        let row = map.hits.get(hover.slot)?.cells.y;
        let x = map.area.right().saturating_add(1);
        let y = row
            .saturating_sub(1)
            .clamp(map.area.top(), map.area.bottom() - 4);
        // At most 52 title cells with one column of padding on each side.
        let area = Rect::new(x, y, 56, 4);
        (map.viewport.intersection(area) == area).then_some((index, area))
    }

    pub(in crate::tui) fn compact_revision(&self) -> Option<(i64, u64)> {
        self.hover.as_ref()?.compact_revision
    }

    pub(in crate::tui) fn resolve_hover(
        &mut self,
        allowed: bool,
        revision: Option<(i64, u64)>,
    ) -> bool {
        let Some(hover) = self.hover.as_mut() else {
            return false;
        };
        let due = hover.due.take();
        if allowed
            && self
                .map
                .as_ref()
                .is_some_and(|m| m.width_limit > 0 && !m.compact() && m.view.animations)
        {
            hover.motion = due.map(|start| Motion {
                due: start + (MARQUEE - PREVIEW),
                offset: 0,
                reviewed: None,
            });
        }
        hover.visible = allowed;
        hover.compact_revision = revision.filter(|_| allowed);
        allowed
    }

    pub(in crate::tui) fn marquee_deadline(&self) -> Option<Instant> {
        Some(self.hover.as_ref()?.motion.as_ref()?.due)
    }

    pub(in crate::tui) fn marquee_review(&self) -> Option<((i64, u64), usize)> {
        self.hover.as_ref()?.motion.as_ref()?.reviewed
    }

    pub(in crate::tui) fn advance_marquee(
        &mut self,
        now: Instant,
        revision: (i64, u64),
        cycle: usize,
    ) -> bool {
        let Some(hover) = self.hover.as_mut() else {
            return false;
        };
        let Some(motion) = hover.motion.as_mut() else {
            return false;
        };
        if now < motion.due {
            return false;
        }
        motion.offset += 1;
        if motion.offset >= cycle {
            hover.motion = None;
        } else {
            motion.reviewed = Some((revision, cycle));
            motion.due = now + STEP;
        }
        true
    }

    pub(super) fn scrolling(
        &self,
        projection: &Projection,
        state: &AppState,
    ) -> Option<(usize, usize)> {
        let offset = self.hover.as_ref()?.motion.as_ref()?.offset;
        if offset == 0 {
            return None;
        }
        let (number, _) = self.hovered_title(projection, state)?;
        Some((number - 1, offset))
    }

    pub(super) fn hovered_title<'a>(
        &self,
        projection: &Projection,
        state: &'a AppState,
    ) -> Option<(usize, &'a str)> {
        if projection.compact()
            || !self.hover.as_ref()?.visible
            || self.map.as_ref() != Some(projection)
        {
            return None;
        }
        let hit = state.hovered_tab()?;
        Some((hit.0 + 1, &hit.1.title))
    }
}

impl AppState {
    pub(in crate::tui) fn hovered_tab(&self) -> Option<(usize, &Tab)> {
        let pointer = &self.tab_pointer;
        let map = pointer.map.as_ref()?;
        let hit = map.hits.get(pointer.hover.as_ref()?.slot)?;
        let tab = self.tabs.open.get(hit.index)?;
        if map.compact()
            && (!self.view.compact_tab_preview
                || self.directory_blurred
                || self.worker_parent.is_some()
                || self.terminals.visible()
                || self.pip.is_some()
                || self.failure.is_some())
        {
            return None;
        }
        (self.tab_pointer_ready()
            && !self.selection.active()
            && !self.debug.panel
            && !pointer.awaiting_scroll()
            && map.current(self)
            && hit.clipped
            && hit.label.is_some()
            && hit.label == LabelStamp::capture(tab))
        .then_some((hit.index, tab))
    }

    /// Only reveal on a settled hover. The hot path reads cell coordinates,
    /// without touching the repository or requesting a full redraw.
    pub(in crate::tui) fn move_over_tabs(&mut self, event: MouseEvent) -> Option<bool> {
        let pointer = &mut self.tab_pointer;
        if pointer.press.is_some()
            || pointer.resize.is_some()
            || pointer.indicator_press.is_some()
            || pointer.awaiting_scroll()
        {
            return None;
        }
        let map = pointer.map.as_ref()?;
        let point = Position::new(event.column, event.row);
        let target = if event.modifiers.is_empty() && map.area.contains(point) {
            map.hits
                .iter()
                .position(|hit| hit.label.is_some() && hit.cells.contains(point))
        } else {
            None
        };
        // Hovering near the trailing space reveals the mark. Only the
        // exact cell that was painted may close a tab. Moving elsewhere
        // inside the title leaves the independent preview timer alone.
        let close = target.filter(|&slot| {
            map.button_owner.is_some()
                && map.hits[slot]
                    .close_cell()
                    .is_some_and(|cell| point.x.saturating_add(2) >= cell.x)
        });
        let changed = close != pointer.close.as_ref().map(|mark| mark.slot);
        if changed {
            pointer.close = close.map(|slot| CloseMark {
                slot,
                painted: false,
            });
        }
        let slot = target.filter(|&slot| map.hits[slot].clipped);
        if slot == pointer.hover.as_ref().map(|hover| hover.slot) {
            return (changed || slot.is_some() || close.is_some()).then_some(changed);
        }
        let changed = pointer.hover.take().is_some_and(|hover| hover.visible) || changed;
        pointer.hover = slot.map(|slot| Hover {
            slot,
            due: Some(Instant::now() + PREVIEW),
            visible: false,
            compact_revision: None,
            motion: None,
        });
        Some(changed)
    }

    pub(in crate::tui) fn tab_pointer_ready(&self) -> bool {
        self.view.mouse_capture
            && !self.leader_pending()
            && self.mini_replay.is_none()
            && self.overlay.is_none()
            && self.tab_switch_ready()
    }

    fn tab_button_owner(&self) -> Option<LabelStamp> {
        let id = self.session_id?;
        if !self.workspace_idle(id)
            || !self.tab_pointer_ready()
            || !self.tabs.memory_ready
            || self.debug.panel
            || self.selection.active()
            || self.tab_link.is_some()
            || !self.tabs.running.is_empty()
            || self.tabs.button_barrier
            || self.clipboard_barrier
            || self.history_barrier
            || self.picker_barrier
        {
            return None;
        }
        LabelStamp::capture(self.tabs.find(id)?)
    }

    pub(in crate::tui) fn tab_button_target(&self, event: MouseEvent) -> bool {
        let pointer = &self.tab_pointer;
        if pointer.resize.is_some()
            || pointer.press.is_some()
            || pointer.indicator_press.is_some()
            || pointer.awaiting_scroll()
        {
            return false;
        }
        let Some(map) = &pointer.map else {
            return false;
        };
        let button = match event.kind {
            MouseEventKind::Down(button) | MouseEventKind::Up(button) => button,
            _ => return false,
        };
        let point = Position::new(event.column, event.row);
        map.add.is_some_and(|rect| rect.contains(point))
            || (!pointer.hidden_search && map.search.is_some_and(|rect| rect.contains(point)))
            || (button == MouseButton::Left
                && pointer
                    .close
                    .as_ref()
                    .and_then(|mark| map.hits.get(mark.slot))
                    .and_then(Hit::close_cell)
                    == Some(point))
    }

    pub(in crate::tui) fn tab_button_gesture(
        &self,
        event: MouseEvent,
        prior: Option<ButtonPress>,
    ) -> Option<ButtonPress> {
        let map = self.tab_pointer.map.as_ref()?;
        if !event.modifiers.is_empty()
            || !self.tab_button_target(event)
            || !map.current(self)
            || map.button_owner.as_ref()? != &self.tab_button_owner()?
        {
            return None;
        }
        let point = Position::new(event.column, event.row);
        let pointer = match event.kind {
            MouseEventKind::Down(button) | MouseEventKind::Up(button) => button,
            _ => return None,
        };
        let button = if map.search.is_some_and(|rect| rect.contains(point)) {
            if pointer != MouseButton::Left {
                return None;
            }
            Button::Search
        } else if map.add.is_some_and(|rect| rect.contains(point)) {
            match pointer {
                MouseButton::Left => Button::New,
                MouseButton::Right => Button::Closed,
                MouseButton::Middle => return None,
            }
        } else {
            let close = self
                .tab_pointer
                .close
                .as_ref()
                .filter(|mark| mark.painted)?;
            let hit = map.hits.get(close.slot)?;
            if hit.label.as_ref()? != &LabelStamp::capture(self.tabs.open.get(hit.index)?)? {
                return None;
            }
            Button::Close(hit.owner.id)
        };
        match (event.kind, prior) {
            (MouseEventKind::Down(_), None) => Some(ButtonPress {
                point,
                button,
                revision: None,
            }),
            (MouseEventKind::Up(_), Some(press))
                if button == press.button && point == press.point =>
            {
                Some(press)
            }
            _ => None,
        }
    }

    /// Keep wheel input on a vertical column or overflowing strip, including
    /// at either boundary. Scrolling never activates a different chat.
    pub(in crate::tui) fn scroll_tabs(&mut self, event: MouseEvent) -> Option<bool> {
        if !self.tab_pointer_ready() {
            return None;
        }
        let map = self.tab_pointer.map.as_ref()?;
        let point = Position::new(event.column, event.row);
        if !map.scrollable()
            || !(map.area.contains(point)
                || (point.x == map.area.right() && map.width_at(point).is_some()))
        {
            return None;
        }
        let direction = match event.kind {
            MouseEventKind::ScrollUp => Direction::Earlier,
            MouseEventKind::ScrollDown => Direction::Later,
            MouseEventKind::ScrollLeft if map.width_limit == 0 => Direction::Earlier,
            MouseEventKind::ScrollRight if map.width_limit == 0 => Direction::Later,
            _ => return None,
        };
        if !map.current(self) {
            self.tab_pointer.clear();
            return Some(true);
        }
        Some(self.shift_tab_window(direction, !event.modifiers.is_empty()))
    }

    fn shift_tab_window(&mut self, direction: Direction, modified: bool) -> bool {
        let Some(map) = self.tab_pointer.map.as_ref() else {
            return false;
        };
        let dragging = self.tab_pointer.dragging();
        let cancel = self.tab_pointer.press.is_some() || self.tab_pointer.resize.is_some();
        self.tab_pointer.indicator_press = None;
        self.tab_pointer.press = None;
        self.tab_pointer.resize = None;
        let visible = map.hits.len();
        if modified || visible == 0 || visible >= map.count {
            if dragging {
                self.tab_pointer.invalidate_hits();
            }
            return cancel;
        }
        let start = self
            .tab_pointer
            .start(map, self, visible)
            .unwrap_or(map.hits[0].index);
        let index = match direction {
            Direction::Earlier => start.saturating_sub(1),
            Direction::Later => (start + 1).min(map.count - visible),
        };
        if index == start {
            if dragging {
                self.tab_pointer.invalidate_hits();
            }
            return cancel;
        }
        // Even if a burst returns to its starting position, wait for a
        // fresh frame before accepting title clicks or close gestures.
        self.tab_pointer.scroll_pending = true;
        self.tab_pointer.window = Some(Window {
            vertical: map.width_limit > 0,
            area: map.area,
            viewport: map.viewport,
            owner: map.owner,
            epoch: map.epoch,
            count: map.count,
            index,
            first: self.tabs.open[index].identity(),
        });
        true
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
        if self.tab_pointer.awaiting_scroll() {
            return Some(Vec::new());
        }
        let id = map.hit(event);
        // While labels are reordered only this left-button drag can use
        // the original hit map. A competing click needs a fresh frame.
        if self.tab_pointer.dragging() && (id.is_none() || !map.accepts_drag(self, event)) {
            self.tab_pointer.invalidate_hits();
            return Some(Vec::new());
        }
        let point = Position::new(event.column, event.row);
        if let Some((pressed, direction)) = self.tab_pointer.indicator_press.take() {
            if event.kind == MouseEventKind::Up(MouseButton::Left)
                && event.modifiers.is_empty()
                && point == pressed
                && map.indicator(point) == Some(direction)
            {
                self.shift_tab_window(direction, false);
            }
            return Some(Vec::new());
        }
        if event.kind == MouseEventKind::Down(MouseButton::Left)
            && event.modifiers.is_empty()
            && self.tab_pointer.press.is_none()
        {
            if let Some(direction) = map.indicator(point) {
                self.tab_pointer.indicator_press = Some((point, direction));
                return Some(Vec::new());
            }
        }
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
                if press.drag.is_some() {
                    pointer.invalidate_hits();
                }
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
