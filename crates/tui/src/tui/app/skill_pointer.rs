//! Private hit-testing for the skills picker. A gesture only moves the
//! highlight. Insertion still requires a complete ID and a fresh key.
use super::{AppState, Host, Overlay};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect, Size};

#[derive(PartialEq, Eq)]
struct Hit {
    bounds: Rect,
    position: usize,
    index: usize,
    label: u64,
}

#[derive(PartialEq, Eq)]
pub(in crate::tui) struct Frame {
    screen: Size,
    selected: usize,
    rows: Vec<Hit>,
}

impl Frame {
    pub(in crate::tui) fn new(screen: Size, selected: usize) -> Self {
        Self {
            screen,
            selected,
            rows: Vec::new(),
        }
    }

    pub(in crate::tui) fn add(&mut self, bounds: Rect, position: usize, index: usize, label: u64) {
        self.rows.push(Hit {
            bounds,
            position,
            index,
            label,
        });
    }

    fn current(&self, state: &AppState) -> bool {
        let Overlay::Skills {
            selected,
            rows,
            matches,
            ..
        } = &state.overlay
        else {
            return false;
        };
        let Some(menu) = &state.skill_menu else {
            return false;
        };
        self.selected == *selected
            && self.rows.iter().all(|hit| {
                matches.get(hit.position) == Some(&hit.index)
                    && rows
                        .get(hit.index)
                        .is_some_and(|(id, label)| menu.label_key(id, label) == hit.label)
            })
    }
}

#[derive(Default)]
pub(in crate::tui) struct Pointer {
    frame: Option<Box<Frame>>,
    pressed: Option<Position>,
}

impl Pointer {
    pub(in crate::tui) fn bind(&mut self, frame: Option<Box<Frame>>) {
        if frame != self.frame {
            self.pressed = None;
        }
        self.frame = frame;
    }

    pub(in crate::tui) fn invalidate(&mut self) {
        self.frame = None;
        self.pressed = None;
    }

    pub(super) fn waiting(&self) -> bool {
        self.frame.is_none() || self.pressed.is_some()
    }

    pub(super) fn pressed(&mut self) -> Option<Position> {
        self.pressed.take()
    }

    pub(super) fn check_screen(&mut self, screen: Size) {
        if self
            .frame
            .as_ref()
            .is_some_and(|frame| frame.screen != screen)
        {
            self.invalidate();
        }
    }

    pub(super) fn complete(&self, state: &AppState) -> bool {
        self.frame.as_ref().is_some_and(|frame| {
            frame.current(state) && frame.rows.iter().any(|hit| hit.position == frame.selected)
        })
    }
}

impl Host {
    pub(super) fn skill_mouse(&mut self, mouse: MouseEvent, pressed: Option<Position>) -> bool {
        use MouseEventKind::{Down, ScrollDown, ScrollUp, Up};
        if !self.state.view.mouse_capture
            || !self.state.prompt_available()
            || self.state.worker_parent.is_some()
            || self.state.active_agent != self.active_agent
            || mouse.kind == MouseEventKind::Moved
        {
            return false;
        }
        let Some(menu) = self.state.skill_menu.as_ref().filter(|menu| menu.focused) else {
            return false;
        };
        let point = Position::new(mouse.column, mouse.row);
        let position = menu
            .pointer
            .frame
            .as_ref()
            .filter(|f| {
                mouse.modifiers.is_empty() && f.current(&self.state) && menu.current(&self.state)
            })
            .and_then(|f| f.rows.iter().find(|hit| hit.bounds.contains(point)))
            .map(|hit| hit.position);
        let Some(menu) = self.state.skill_menu.as_mut() else {
            return false;
        };
        let Some(position) = position else {
            menu.pointer.invalidate();
            return true;
        };
        match mouse.kind {
            Down(MouseButton::Left) => menu.pointer.pressed = Some(point),
            Up(MouseButton::Left) if pressed == Some(point) => {
                if let Overlay::Skills { selected, .. } = &mut self.state.overlay {
                    *selected = position;
                }
                menu.invalidate();
            }
            ScrollUp => self.state.move_overlay_selection(-1),
            ScrollDown => self.state.move_overlay_selection(1),
            _ => menu.pointer.invalidate(),
        }
        true
    }
}
