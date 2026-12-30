//! Bind a job gesture to a complete row of the actual private dialog.
//! The pointer can ask for an ordinary output snapshot, never a stop,
//! clipboard write, refresh, follow or delivery.
use super::{AppState, Effect, Host, Overlay};
use crate::tui::{
    state::jobs::{Key, Menu, Row},
    tabs::Identity,
};
use crossterm::event::{Event, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect, Size};
use std::path::PathBuf;

#[derive(Clone, PartialEq, Eq)]
struct Owner {
    tab: Identity,
    workspace: PathBuf,
    model: String,
    agent: Option<String>,
    epoch: u64,
    turn: Option<u64>,
    mini: Option<usize>,
    screen: Size,
    chat: Rect,
    panel: Rect,
    select: Option<String>,
    count: usize,
    output: Option<Key>,
}

impl Owner {
    fn capture(state: &AppState, menu: &Menu, screen: Size, panel: Rect) -> Option<Self> {
        let area = Rect::new(0, 0, screen.width, screen.height);
        if !state.view.mouse_capture
            || !state.activity_has_jobs()
            || state.directory_blurred
            || state.terminals.focused()
            || state.terminals.exclusive(area)
            || state.selection.active()
            || state.cancelling
            || state.quit_armed
            || state.leader_pending()
            || state.session_id != Some(menu.session)
            || state.shell_turn != menu.turn
            || !menu.focused
            || menu.confirm.is_some()
        {
            return None;
        }
        Some(Self {
            tab: state.tabs.find(menu.session)?.identity(),
            workspace: state.workspace_root.clone(),
            model: state.model_id.clone(),
            agent: state.active_agent.clone(),
            epoch: state.transcript_epoch,
            turn: menu.turn,
            mini: state.mini_replay,
            screen,
            chat: state.terminals.chat_area(area),
            panel,
            select: crate::tui::keymap::Activity::Jobs
                .hints(&state.keymap)
                .select,
            count: menu.rows.len(),
            output: if menu.output.is_some() {
                Some(menu.row()?.key.clone())
            } else {
                None
            },
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct Choice {
    owner: Owner,
    index: usize,
    pub(in crate::tui) row: Row,
}

impl Choice {
    pub(in crate::tui) fn screen(&self) -> Size {
        self.owner.screen
    }

    pub(super) fn current(&self, state: &AppState, menu: &Menu) -> bool {
        self.index == menu.selected
            && menu.row() == Some(&self.row)
            && Owner::capture(state, menu, self.owner.screen, self.owner.panel).as_ref()
                == Some(&self.owner)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct Frame {
    owner: Owner,
    selected: usize,
    cells: Vec<(Rect, usize, Row)>,
}

impl Frame {
    pub(in crate::tui) fn new(
        state: &AppState,
        menu: &Menu,
        screen: Size,
        panel: Rect,
    ) -> Option<Box<Self>> {
        if menu.pending.is_some() || menu.screen != Some(screen) {
            return None;
        }
        Some(Box::new(Self {
            owner: Owner::capture(state, menu, screen, panel)?,
            selected: menu.selected,
            cells: Vec::new(),
        }))
    }

    pub(in crate::tui) fn add(&mut self, area: Rect, index: usize, row: &Row) {
        self.cells.push((area, index, row.clone()));
    }

    fn current(&self, state: &AppState, menu: &Menu) -> bool {
        self.selected == menu.selected
            && menu.screen == Some(self.owner.screen)
            && menu.pending.is_none()
            && Owner::capture(state, menu, self.owner.screen, self.owner.panel).as_ref()
                == Some(&self.owner)
            && self
                .cells
                .iter()
                .all(|(_, i, row)| menu.rows.get(*i) == Some(row))
    }

    fn hit(&self, point: Position) -> Option<Choice> {
        let (_, index, row) = self
            .cells
            .iter()
            .find(|(rect, _, _)| rect.contains(point))?;
        Some(Choice {
            owner: self.owner.clone(),
            index: *index,
            row: row.clone(),
        })
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(in crate::tui) struct Pointer {
    pub(in crate::tui) frame: Option<Box<Frame>>,
    pressed: Option<Position>,
    review: Option<Box<Choice>>,
    pub(super) waiting: bool,
}

impl Pointer {
    pub(in crate::tui) fn again(&self, frame: &Frame) -> bool {
        self.review.as_deref().is_some_and(|picked| {
            picked.owner == frame.owner
                && picked.index == frame.selected
                && frame
                    .cells
                    .iter()
                    .any(|(_, i, row)| *i == picked.index && *row == picked.row)
        })
    }

    pub(in crate::tui) fn finish_frame(&mut self, old: Option<Box<Frame>>) {
        if old != self.frame {
            self.pressed = None;
        }
        if self.frame.as_deref().is_none_or(|frame| !self.again(frame)) {
            self.review = None;
        }
        self.waiting = false;
    }

    fn cancel(&mut self) {
        self.pressed = None;
        self.review = None;
    }
}

impl Host {
    pub(super) fn interrupt_job_pointer(&mut self, event: &Event) {
        let available = self.state.prompt_available()
            && self.state.view.mouse_capture
            && !self.state.directory_blurred;
        let Overlay::Jobs(menu) = &mut self.state.overlay else {
            return;
        };
        if let Event::Mouse(mouse) = event {
            if available
                && mouse.modifiers.is_empty()
                && menu.pointer.frame.as_deref().is_some_and(|frame| {
                    frame.owner.panel.contains((mouse.column, mouse.row).into())
                })
            {
                return;
            }
        }
        if menu.pointer.pressed.is_some() {
            // A held button cannot be completed by Enter or a remapped key.
            menu.disarm();
        } else {
            menu.pointer.cancel();
        }
    }

    pub(super) fn job_mouse(&mut self, mouse: MouseEvent, blocked: bool) -> Vec<Effect> {
        use MouseEventKind::{Down, Moved, ScrollDown, ScrollUp, Up};
        let Overlay::Jobs(menu) = &mut self.state.overlay else {
            return Vec::new();
        };
        if menu.pending.is_some() {
            return Vec::new();
        }
        if !matches!(mouse.kind, ScrollUp | ScrollDown)
            && (menu.confirm.is_some() || menu.output.is_some())
        {
            // Keep the original confirmation and follow cancellation on
            // non-wheel input. A list click cannot act on either surface.
            menu.disarm();
            return Vec::new();
        }
        if menu.pointer.waiting {
            // Drain any buffered presses before the first selection paint.
            menu.pointer.cancel();
            return Vec::new();
        }
        if mouse.kind == Moved && menu.pointer.pressed.is_none() {
            return Vec::new();
        }
        let mut pointer = std::mem::take(&mut menu.pointer);
        let pressed = pointer.pressed.take();
        let point = Position::new(mouse.column, mouse.row);
        let Overlay::Jobs(menu) = &self.state.overlay else {
            return Vec::new();
        };
        let Some(frame) = pointer.frame.as_deref().filter(|frame| {
            !blocked
                && mouse.modifiers.is_empty()
                && frame.owner.panel.contains(point)
                && frame.current(&self.state, menu)
        }) else {
            return Vec::new();
        };
        if matches!(mouse.kind, ScrollUp | ScrollDown) && pressed.is_none() {
            if let Overlay::Jobs(menu) = &mut self.state.overlay {
                menu.step(mouse.kind == ScrollDown, false);
            }
            return Vec::new();
        }
        let Some(pick) = frame.hit(point) else {
            return Vec::new();
        };
        let again = pointer.again(frame) && pick.index == frame.selected;
        match mouse.kind {
            Down(MouseButton::Left) if pressed.is_none() => {
                pointer.pressed = Some(point);
                if let Overlay::Jobs(menu) = &mut self.state.overlay {
                    menu.pointer = pointer;
                }
            }
            Up(MouseButton::Left) if pressed == Some(point) && self.current_job_row(&pick.row) => {
                let Overlay::Jobs(menu) = &mut self.state.overlay else {
                    return Vec::new();
                };
                self.state.suppress_repeat = true;
                if again {
                    return menu.request_output(Some(Box::new(pick)));
                }
                menu.disarm();
                menu.selected = pick.index;
                menu.pointer.review = Some(Box::new(pick));
                menu.pointer.waiting = true;
            }
            _ => {}
        }
        Vec::new()
    }
}
