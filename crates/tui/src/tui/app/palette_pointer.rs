//! The palette shares a screen with consequential commands. A pointer may
//! highlight complete labels and open a few local pickers. It cannot confirm
//! a command or substitute for a keyboard event.
use super::{AppState, Effect, Host, Overlay};
use crate::tui::palette::{Palette, Row};
use crossterm::event::{Event, KeyCode, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect, Size};

#[derive(PartialEq)]
pub(in crate::tui) struct Frame {
    screen: Size,
    mini: Option<usize>,
    area: Rect,
    start: usize,
    selected: usize,
    total: usize,
    // Do not retain the query, draft, or an unpainted command's text.
    rows: Vec<Option<Row>>,
}

impl Frame {
    pub(in crate::tui) fn new(
        screen: Size,
        mini: Option<usize>,
        menu: &Palette,
        area: Rect,
        start: usize,
        rows: Vec<Option<Row>>,
    ) -> Self {
        Self {
            screen,
            mini,
            area,
            start,
            selected: menu.selected,
            total: menu.rows.len(),
            rows,
        }
    }

    fn matches(&self, state: &AppState, menu: &Palette) -> bool {
        self.mini == state.mini_replay
            && self.selected == menu.selected
            && self.total == menu.rows.len()
            && menu.pointer_owner(state)
    }

    fn row(&self, index: usize) -> Option<&Row> {
        self.rows.get(index.checked_sub(self.start)?)?.as_ref()
    }

    fn hit(&self, point: Position, menu: &Palette) -> Option<usize> {
        if !self.area.contains(point) {
            return None;
        }
        let index = self.start + usize::from(point.y - self.area.y);
        (Some(self.row(index)?) == menu.rows.get(index)).then_some(index)
    }
}

struct Review {
    index: usize,
    row: Row,
    mini: Option<usize>,
    second: Option<Size>,
}

#[derive(Default)]
pub(in crate::tui) struct Pointer {
    pub(in crate::tui) frame: Option<Box<Frame>>,
    pressed: Option<Position>,
    review: Option<Box<Review>>,
    arriving: bool,
}

impl std::fmt::Debug for Pointer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PalettePointer")
            .field("visible", &self.frame.is_some())
            .finish_non_exhaustive()
    }
}

impl Pointer {
    pub(in crate::tui) fn awaiting_frame(&self) -> bool {
        self.arriving || self.review.is_some() && self.frame.is_none()
    }

    pub(super) fn check_screen(&mut self, screen: Size, captured: bool) -> bool {
        if self
            .frame
            .as_ref()
            .is_some_and(|frame| frame.screen != screen || !captured)
        {
            let active = self.pressed.is_some() || self.review.is_some();
            self.interrupt();
            return active;
        }
        false
    }

    fn interrupt(&mut self) {
        self.frame = None;
        self.pressed = None;
        if let Some(review) = &mut self.review {
            review.second = None;
        }
    }

    pub(in crate::tui) fn finish_frame(&mut self, last: Option<Box<Frame>>) {
        if self.frame.is_none()
            || last.is_some() && self.frame != last
            || self
                .review
                .as_ref()
                .and_then(|review| review.second)
                .is_some_and(|screen| {
                    self.frame
                        .as_ref()
                        .is_none_or(|frame| frame.screen != screen)
                })
        {
            self.pressed = None;
            if let Some(review) = &mut self.review {
                review.second = None;
            }
        }
    }

    pub(in crate::tui) fn arrived(&mut self) {
        self.arriving = false;
    }

    pub(in crate::tui) fn opens_on_click(&self, menu: &Palette, row: &Row, screen: Size) -> bool {
        self.review.as_ref().is_some_and(|review| {
            !menu.pasted
                && review.second == Some(screen)
                && review.index == menu.selected
                && review.row == *row
                && row.pointer_chooser()
        })
    }
}

impl AppState {
    pub(in crate::tui) fn palette_pointer_ready(&self) -> bool {
        let pointer = &self.palette_pointer;
        if pointer.pressed.is_some() {
            return false;
        }
        let Some(review) = pointer.review.as_deref() else {
            return true;
        };
        let Overlay::Palette(menu) = &self.overlay else {
            return false;
        };
        review.index == menu.selected
            && review.mini == self.mini_replay
            && menu.rows.get(menu.selected) == Some(&review.row)
            && pointer.frame.as_ref().is_some_and(|frame| {
                frame.matches(self, menu) && frame.row(menu.selected) == Some(&review.row)
            })
    }

    fn point_to_palette(&mut self, index: usize, second: Option<Size>) {
        let Overlay::Palette(menu) = &mut self.overlay else {
            return;
        };
        let Some(row) = menu.rows.get(index) else {
            return;
        };
        menu.selected = index;
        if let Some(target) = &mut self.transcript_palette {
            target.reviewed = None;
        }
        self.palette_pointer = Pointer {
            review: Some(Box::new(Review {
                index,
                row: row.clone(),
                mini: self.mini_replay,
                second,
            })),
            ..Default::default()
        };
    }
}

impl Host {
    pub(super) fn palette_input_blocked(&mut self, event: &Event) -> bool {
        let enter = matches!(event, Event::Key(key) if key.code == KeyCode::Enter
            && key.kind != KeyEventKind::Release && key.modifiers.is_empty());
        if self.state.palette_pointer.arriving && enter && self.state.prompt_available() {
            return true;
        }
        if !matches!(self.state.overlay, Overlay::Palette(_)) {
            return false;
        }
        if !self.state.prompt_available() {
            self.state.palette_pointer.interrupt();
            return false;
        }
        if enter {
            if self.state.palette_pointer.pressed.is_some() {
                self.state.palette_pointer.interrupt();
                return true;
            }
            return self.state.palette_pointer.review.is_some()
                && (!self.state.palette_pointer_ready()
                    || self.prompt_owner(self.session_id).is_none());
        }
        if !matches!(event, Event::Mouse(_)) {
            self.state.palette_pointer.interrupt();
        }
        false
    }

    pub(super) fn palette_mouse(&mut self, mouse: MouseEvent, blocked: bool) -> Vec<Effect> {
        use MouseEventKind::{Down, Moved, ScrollDown, ScrollUp, Up};
        let pressed = self.state.palette_pointer.pressed.take();
        if mouse.kind == Moved && pressed.is_none() {
            return Vec::new();
        }
        let Overlay::Palette(menu) = &self.state.overlay else {
            return Vec::new();
        };
        let point = Position::new(mouse.column, mouse.row);
        let Some((index, screen)) = self
            .state
            .palette_pointer
            .frame
            .as_deref()
            .filter(|frame| {
                !blocked && mouse.modifiers.is_empty() && frame.matches(&self.state, menu)
            })
            .and_then(|frame| Some((frame.hit(point, menu)?, frame.screen)))
        else {
            self.state.palette_pointer.interrupt();
            return Vec::new();
        };

        match mouse.kind {
            Down(MouseButton::Left) if pressed.is_none() => {
                self.state.palette_pointer.pressed = Some(point);
            }
            Up(MouseButton::Left) if pressed == Some(point) => {
                let row = &menu.rows[index];
                if index == menu.selected
                    && self.state.palette_pointer.opens_on_click(menu, row, screen)
                    && self.state.palette_pointer_ready()
                {
                    if row.blocked(&self.state).is_some()
                        || !self.model_owner(self.session_id)
                        || !self
                            .runtime
                            .snapshot_manager
                            .history_matches(&self.runtime.repository)
                    {
                        self.state.palette_pointer.interrupt();
                        return Vec::new();
                    }
                    let effects = self.state.accept_palette();
                    self.state.palette_pointer.arriving = true;
                    return effects;
                }
                self.state.point_to_palette(index, Some(screen));
            }
            ScrollUp | ScrollDown if pressed.is_none() => {
                let count = menu.rows.len();
                let index = if mouse.kind == ScrollUp {
                    menu.selected.checked_sub(1).unwrap_or(count - 1)
                } else {
                    (menu.selected + 1) % count
                };
                self.state.point_to_palette(index, None);
            }
            _ => self.state.palette_pointer.interrupt(),
        }
        Vec::new()
    }
}
