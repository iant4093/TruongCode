//! A row can open only a preview, after a second click on a fresh frame.
//! The pointer never owns attachment bytes, a confirmation or an undo action.
use super::{AppState, Effect, Overlay, Picker, Row};
use crossterm::event::{Event, KeyCode, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect, Size};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct Paint {
    screen: Size,
    session: Uuid,
    rows: Arc<[Row]>,
    matches: Vec<usize>,
    selected: usize,
    cells: Vec<(Rect, usize)>,
}

impl Paint {
    pub(in crate::tui) fn new(menu: &Picker, state: &AppState, screen: Size) -> Option<Box<Self>> {
        menu.pointer_ready(state).then(|| {
            Box::new(Self {
                screen,
                session: menu.session,
                rows: Arc::clone(&menu.rows),
                matches: menu.matches.clone(),
                selected: menu.selected,
                cells: Vec::new(),
            })
        })
    }

    pub(in crate::tui) fn add(&mut self, rect: Rect, index: usize) {
        self.cells.push((rect, index));
    }

    fn matches(&self, menu: &Picker) -> bool {
        self.session == menu.session
            && self.matches == menu.matches
            && Arc::ptr_eq(&self.rows, &menu.rows)
    }

    fn hit(&self, menu: &Picker, point: Position) -> Option<usize> {
        if self.selected != menu.selected || !self.matches(menu) {
            return None;
        }
        self.cells
            .iter()
            .find_map(|(area, index)| area.contains(point).then_some(*index))
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(in crate::tui) struct Pointer {
    paint: Option<Box<Paint>>,
    pressed: Option<Position>,
    again: Option<usize>,
    waiting: bool,
}

impl Pointer {
    fn disarm(&mut self) {
        self.pressed = None;
        self.again = None;
    }

    pub(in crate::tui) fn waiting(&self) -> bool {
        self.waiting
    }

    pub(in crate::tui) fn screen_changed(&mut self, screen: Size) -> bool {
        if self
            .paint
            .as_ref()
            .is_some_and(|paint| paint.screen != screen)
        {
            *self = Self::default();
            return true;
        }
        false
    }

    // The visible window may shift to keep the newly selected row centered.
    // A press in progress, in contrast, needs the very same painted cells.
    pub(in crate::tui) fn again(&self, paint: &Paint) -> bool {
        self.again == Some(paint.selected)
            && paint.cells.iter().any(|(_, i)| *i == paint.selected)
            && self.paint.as_ref().is_some_and(|old| {
                old.screen == paint.screen
                    && old.session == paint.session
                    && old.matches == paint.matches
                    && Arc::ptr_eq(&old.rows, &paint.rows)
                    && (self.waiting || old.cells == paint.cells)
            })
    }

    pub(in crate::tui) fn bind(&mut self, paint: Option<Box<Paint>>) {
        if paint.as_ref().is_none_or(|p| !self.again(p)) {
            self.again = None;
        }
        if self.paint != paint {
            self.pressed = None;
        }
        self.paint = paint;
        self.waiting = false;
    }
}

impl Picker {
    fn pointer_ready(&self, state: &AppState) -> bool {
        self.list_current(state)
            && !state.directory_blurred
            && state.view.mouse_capture
            && self.undo.is_none()
            && self.reuse.is_none()
            && self.armed.is_none()
    }
}

impl AppState {
    pub(in crate::tui) fn fork_input_blocked(&mut self, event: &Event) -> bool {
        let available = self.prompt_available();
        let Overlay::Fork(menu) = &mut self.overlay else {
            return false;
        };
        if menu.preview.is_some() || available && matches!(event, Event::Mouse(_)) {
            return false;
        }
        let held = menu.pointer.pressed.is_some();
        menu.pointer.disarm();
        if !available
            || matches!(
                event,
                Event::Resize(..) | Event::FocusLost | Event::FocusGained
            )
        {
            menu.pointer = Pointer::default();
        }
        held && available && matches!(event, Event::Key(key) if key.code == KeyCode::Enter)
    }

    pub(in crate::tui) fn fork_list_mouse(
        &mut self,
        mouse: MouseEvent,
        blocked: bool,
    ) -> Option<Effect> {
        use MouseEventKind::{Down, ScrollDown, ScrollUp, Up};
        let point = Position::new(mouse.column, mouse.row);
        let ready =
            !blocked && matches!(&self.overlay, Overlay::Fork(menu) if menu.pointer_ready(self));
        let Overlay::Fork(menu) = &mut self.overlay else {
            return None;
        };
        let pressed = menu.pointer.pressed.take();
        if matches!(mouse.kind, ScrollUp | ScrollDown) && !blocked && pressed.is_none() {
            menu.pointer.disarm();
            self.handle_mouse(mouse.kind);
            return None;
        }
        let Some(index) = menu
            .pointer
            .paint
            .as_ref()
            .filter(|_| ready && mouse.modifiers.is_empty() && !menu.pointer.waiting)
            .and_then(|paint| paint.hit(menu, point))
        else {
            menu.pointer.disarm();
            return None;
        };
        match mouse.kind {
            Down(MouseButton::Left) if pressed.is_none() => menu.pointer.pressed = Some(point),
            Up(MouseButton::Left) if pressed == Some(point) => {
                self.suppress_repeat = true;
                if menu.selected == index && menu.pointer.again == Some(index) {
                    return menu.request_preview();
                }
                menu.selected = index;
                menu.visible = false;
                menu.pointer.again = Some(index);
                menu.pointer.waiting = true;
            }
            _ => menu.pointer.disarm(),
        }
        None
    }
}
