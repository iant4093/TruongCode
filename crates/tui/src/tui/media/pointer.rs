//! The gallery can only manipulate pixels from its last unobscured frame.
//! Keep a weak identity so a stale gesture cannot retain a closed preview.
use super::{AppState, ImageView, Overlay, Preview, Source, Thumbnail};
use crossterm::event::{Event, MouseButton::Left, MouseEvent, MouseEventKind::*};
use ratatui::layout::{Position, Rect, Size};
use std::sync::{Arc, Weak};
use uuid::Uuid;

#[derive(Clone)]
struct Pixels(Weak<Thumbnail>);

impl PartialEq for Pixels {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

#[derive(Clone, PartialEq)]
struct Owner {
    session: Uuid,
    epoch: u64,
    parent: Option<Uuid>,
    selection: Uuid,
    source: Source,
    pixels: Option<Pixels>,
}

#[derive(Clone, PartialEq)]
struct Card {
    index: usize,
    rect: Rect,
    source: Source,
    mime: &'static str,
    pixels: Option<Pixels>,
}

impl Card {
    fn new(state: &AppState, index: usize, rect: Rect) -> Option<Self> {
        let Overlay::Media(menu) = &state.overlay else {
            return None;
        };
        let row = menu.rows.get(index)?;
        if index == menu.selected
            || matches!(row.source, Source::Tool(..)) && state.view.hide_tool_details
        {
            return None;
        }
        Some(Self {
            index,
            rect,
            source: row.source,
            mime: row.mime,
            pixels: super::strip::cached(state, menu, index)
                .map(|image| Pixels(Arc::downgrade(image))),
        })
    }
}

#[derive(Clone, PartialEq)]
struct Painted {
    owner: Owner,
    screen: Size,
    dialog: Rect,
    stage: Rect,
    view: ImageView,
    cells: Vec<(u16, u16)>,
    cards: Vec<Card>,
}

#[derive(Clone, PartialEq)]
struct DragStart {
    point: (u16, u16),
    initial: ImageView,
    expected: ImageView,
}

#[derive(Clone, Default, PartialEq)]
pub(in crate::tui) struct Pointer {
    blurred: bool,
    frame: Option<Box<Painted>>,
    drag: Option<Box<DragStart>>,
    card: Option<(Position, usize)>,
}

impl Pointer {
    pub(in crate::tui) fn clear(&mut self) {
        self.frame = None;
        self.drag = None;
        self.card = None;
    }

    pub(in crate::tui) fn interrupt(&mut self, event: &Event) {
        match event {
            Event::Mouse(_) => return,
            Event::FocusLost => self.blurred = true,
            Event::FocusGained => self.blurred = false,
            _ => {}
        }
        self.clear();
    }

    pub(in crate::tui) fn check_screen(&mut self, size: Size) -> bool {
        if self
            .frame
            .as_ref()
            .is_some_and(|frame| frame.screen != size)
        {
            self.clear();
            return false;
        }
        true
    }
}

impl AppState {
    pub(in crate::tui) fn media_visible(&self) -> bool {
        let Overlay::Media(menu) = &self.overlay else {
            return false;
        };
        self.tab_idle()
            && !self.selection.active()
            && self.session_id == Some(menu.session)
            && self.pending_files.batch_id() == menu.staged_batch
            && !menu.pointer.blurred
            && menu.item().is_some_and(|item| {
                !matches!(item.source, Source::Tool(..)) || !self.view.hide_tool_details
            })
    }

    fn media_pointer_owner(&self) -> Option<Owner> {
        let Overlay::Media(menu) = &self.overlay else {
            return None;
        };
        if !self.view.mouse_capture || !self.media_visible() || menu.removing() {
            return None;
        }
        Some(Owner {
            session: menu.session,
            epoch: self.transcript_epoch,
            parent: self.worker_parent,
            selection: menu.selection,
            source: menu.item()?.source,
            pixels: match &menu.preview {
                Preview::Ready(image) => Some(Pixels(Arc::downgrade(image))),
                _ => None,
            },
        })
    }

    pub(in crate::tui) fn paint_media_pointer(
        &mut self,
        screen: Size,
        dialog: Rect,
        stage: Rect,
        cells: impl FnOnce() -> Vec<(u16, u16)>,
    ) {
        let owner = self.media_pointer_owner();
        let cards = match &self.overlay {
            Overlay::Media(menu) if owner.is_some() => menu
                .frame
                .and_then(|frame| frame.strip)
                .into_iter()
                .flat_map(super::strip::Strip::cards)
                .filter_map(|(index, rect)| Card::new(self, index, rect))
                .collect(),
            _ => Vec::new(),
        };
        let Overlay::Media(menu) = &mut self.overlay else {
            return;
        };
        let pointer = &mut menu.pointer;
        let Some(owner) = owner.filter(|_| !stage.is_empty() && menu.panel.is_none()) else {
            pointer.clear();
            return;
        };
        if pointer.frame.as_ref().is_none_or(|frame| {
            frame.owner != owner
                || frame.stage != stage
                || frame.screen != screen
                || frame.cards != cards
        }) || pointer
            .drag
            .as_ref()
            .is_some_and(|drag| drag.expected != menu.view)
        {
            pointer.drag = None;
            pointer.card = None;
        }
        let cells = if owner.pixels.is_some() {
            cells()
        } else {
            Vec::new()
        };
        pointer.frame = Some(Box::new(Painted {
            owner,
            screen,
            dialog,
            stage,
            view: menu.view,
            cells,
            cards,
        }));
    }

    /// A press belongs only to the exact painted card under that cell.
    /// A drag, key, changed frame or unrelated mouse event consumes it.
    pub(in crate::tui) fn media_card_click(
        &mut self,
        mouse: MouseEvent,
        blocked: bool,
    ) -> Option<usize> {
        let Overlay::Media(menu) = &mut self.overlay else {
            return None;
        };
        let pending = menu.pointer.card.take();
        if blocked
            || !matches!(mouse.kind, Down(Left) | Up(Left))
            || !mouse.modifiers.is_empty()
            || menu.pointer.drag.is_some()
            || menu.panel.is_some()
        {
            return None;
        }
        let owner = self.media_pointer_owner()?;
        let Overlay::Media(menu) = &self.overlay else {
            return None;
        };
        let frame = menu.pointer.frame.as_ref()?;
        if frame.owner != owner || frame.view != menu.view || !super::strip::visible(self, menu) {
            return None;
        }
        let point = Position::new(mouse.column, mouse.row);
        let card = frame.cards.iter().find(|card| card.rect.contains(point))?;
        if Card::new(self, card.index, card.rect).as_ref() != Some(card) {
            return None;
        }
        let index = card.index;
        if mouse.kind == Up(Left) {
            if pending != Some((point, index))
                || self.media_items().get(index) != menu.rows.get(index)
            {
                return None;
            }
            return Some(index);
        }
        if pending.is_none() {
            if let Overlay::Media(menu) = &mut self.overlay {
                menu.pointer.card = Some((point, index));
            }
        }
        None
    }

    /// Only an explicit wheel over the gallery's own chrome can pass through
    /// to the existing item navigator. All other gestures stop at the modal.
    pub(in crate::tui) fn media_pointer(
        &mut self,
        mouse: MouseEvent,
        blocked: bool,
    ) -> Option<bool> {
        let current = self.media_pointer_owner();
        let Overlay::Media(menu) = &mut self.overlay else {
            return Some(false);
        };
        if menu.panel.is_some() {
            if blocked
                || current.is_none()
                || !mouse.modifiers.is_empty()
                || !menu.frame.is_some_and(|frame| {
                    frame
                        .dialog
                        .contains(Position::new(mouse.column, mouse.row))
                })
            {
                return Some(false);
            }
            return Some(match mouse.kind {
                ScrollUp => menu.scroll_panel(super::KeyCode::Up),
                ScrollDown => menu.scroll_panel(super::KeyCode::Down),
                _ => false,
            });
        }
        if menu.removing() && matches!(mouse.kind, Down(_) | ScrollUp | ScrollDown) {
            menu.cancel_remove();
            menu.pointer.clear();
            return Some(true);
        }
        let pointer = &mut menu.pointer;
        let drag = pointer.drag.take();
        if !matches!(mouse.kind, ScrollUp | ScrollDown | Down(Left) | Drag(Left)) {
            return Some(false);
        }
        let Some(frame) = pointer.frame.as_ref().filter(|frame| {
            !blocked && current.as_ref() == Some(&frame.owner) && frame.view == menu.view
        }) else {
            pointer.clear();
            return Some(false);
        };
        let point = (mouse.column, mouse.row);
        let position = Position::new(point.0, point.1);
        if !mouse.modifiers.is_empty() || !frame.dialog.contains(position) {
            return Some(false);
        }
        if drag.is_none()
            && matches!(mouse.kind, ScrollUp | ScrollDown)
            && (frame.owner.pixels.is_none() || !frame.stage.contains(position))
        {
            return None;
        }
        let Preview::Ready(image) = &menu.preview else {
            return Some(false);
        };
        // Cells are collected in row-major order after blending. Letterbox
        // margins and transparent padding must not receive pointer input.
        if frame
            .cells
            .binary_search_by_key(&(point.1, point.0), |&(x, y)| (y, x))
            .is_err()
        {
            return Some(false);
        }
        let source = image.pixels.dimensions();
        let next = match mouse.kind {
            ScrollUp | ScrollDown if drag.is_none() => {
                let local = (point.0 - frame.stage.x, point.1 - frame.stage.y);
                menu.view.wheel(source, local, mouse.kind == ScrollUp)
            }
            Down(Left) if drag.is_none() => {
                pointer.drag = Some(Box::new(DragStart {
                    point,
                    initial: menu.view,
                    expected: menu.view,
                }));
                None
            }
            Drag(Left) => {
                let Some(mut drag) = drag else {
                    return Some(false);
                };
                let dx = i32::from(mouse.column) - i32::from(drag.point.0);
                let dy = i32::from(mouse.row) - i32::from(drag.point.1);
                let next = drag.initial.drag(source, dx, dy);
                drag.expected = next.unwrap_or(menu.view);
                pointer.drag = Some(drag);
                next
            }
            _ => None,
        };
        if let Some(next) = next.filter(|view| *view != menu.view) {
            menu.view = next;
            return Some(true);
        }
        Some(false)
    }
}
