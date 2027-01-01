//! Only complete list rows may be picked. The second gesture requires
//! the full selected UUID on screen, and can only request metadata.
use super::{AppState, Effect, Host, Overlay};
use crate::tui::{
    state::workers::{Menu, Row},
    tabs::Identity,
};
use crossterm::event::{Event, MouseButton, MouseEvent, MouseEventKind};
use opencode_core::AgentMode;
use ratatui::layout::{Position, Rect, Size};
use std::{fmt, path::PathBuf};
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq)]
struct Owner {
    tab: Identity,
    ticket: Uuid,
    workspace: PathBuf,
    model: String,
    mode: AgentMode,
    agent: Option<String>,
    epoch: u64,
    busy: bool,
    mini: Option<usize>,
    active: bool,
    mouse: bool,
    list_revision: u64,
    details: Option<(Uuid, Option<usize>, usize)>,
    screen: Size,
    chat: Rect,
    panel: Rect,
}

impl Owner {
    fn capture(state: &AppState, menu: &Menu, screen: Size, panel: Rect) -> Option<Self> {
        let area = Rect::new(0, 0, screen.width, screen.height);
        if !state.prompt_available()
            || !state.has_workers_command()
            || state.worker_parent.is_some()
            || state.session_id != Some(menu.session)
            || state.directory_blurred
            || state.terminals.focused()
            || state.terminals.exclusive(area)
            || state.selection.active()
            || state.quit_armed
            || state.leader_pending()
            || menu.confirm.is_some()
            || menu.prefer_busy
        {
            return None;
        }
        Some(Self {
            tab: state.tabs.find(menu.session)?.identity(),
            ticket: menu.ticket,
            workspace: state.workspace_root.clone(),
            model: state.model_id.clone(),
            mode: state.mode,
            agent: state.active_agent.clone(),
            epoch: state.transcript_epoch,
            busy: state.busy,
            mini: state.mini_replay,
            active: menu.active,
            mouse: state.view.mouse_capture,
            list_revision: menu.list_revision,
            details: menu
                .details
                .as_ref()
                .map(|d| (d.id, d.history.as_ref().map(|h| h.from_bottom), d.offset)),
            screen,
            chat: state.terminals.chat_area(area),
            panel,
        })
    }

    fn current(&self, state: &AppState, menu: &Menu) -> bool {
        Self::capture(state, menu, self.screen, self.panel).as_ref() == Some(self)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct Choice {
    owner: Owner,
    index: usize,
    pub(in crate::tui) row: Row,
}

impl fmt::Debug for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Choice")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

impl Choice {
    pub(super) fn current(&self, state: &AppState) -> bool {
        matches!(&state.overlay, Overlay::Workers(menu)
            if self.owner.mouse && !menu.filtering() && self.index == menu.selected
                && menu.details.is_none()
                && menu.row() == Some(&self.row)
                && self.owner.current(state, menu))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::tui) struct Frame {
    owner: Owner,
    selected: usize,
    pub(in crate::tui) selected_id: Option<Uuid>,
    pub(in crate::tui) branch: Option<(bool, usize)>,
    cells: Vec<(Rect, usize, Row)>,
}

impl Frame {
    pub(in crate::tui) fn new(
        state: &AppState,
        menu: &Menu,
        screen: Size,
        panel: Rect,
    ) -> Option<Box<Self>> {
        if !menu.visible || menu.pending.is_some() {
            return None;
        }
        Some(Box::new(Self {
            owner: Owner::capture(state, menu, screen, panel)?,
            selected: menu.selected,
            selected_id: None,
            branch: None,
            cells: Vec::new(),
        }))
    }

    pub(in crate::tui) fn add(&mut self, area: Rect, index: usize, row: &Row) {
        self.cells.push((area, index, row.clone()));
    }

    // The filtered keyboard list needs the same owner and full selected ID
    // as a click, even if this terminal has mouse capture turned off.
    pub(in crate::tui) fn reviewed(state: &AppState) -> bool {
        let Overlay::Workers(menu) = &state.overlay else {
            return false;
        };
        menu.pointer.frame.as_deref().is_some_and(|frame| {
            frame.selected_id == menu.row().map(|row| row.id) && frame.current(state, menu)
        })
    }

    fn current(&self, state: &AppState, menu: &Menu) -> bool {
        let mut rows = menu.filtered().enumerate();
        menu.visible
            && menu.pending.is_none()
            && self.selected == menu.selected
            && self.owner.current(state, menu)
            && self.cells.iter().all(|(_, i, row)| {
                rows.find(|(index, _)| index == i)
                    .is_some_and(|(_, shown)| shown == row)
            })
    }

    // In addition to the owner and full selected ID, require the whole
    // parent row and the same operation and count in the painted title.
    pub(in crate::tui) fn reviewed_branch(menu: &Menu) -> bool {
        let Some(frame) = menu.pointer.frame.as_deref() else {
            return false;
        };
        frame.branch.is_some()
            && frame.cells.iter().any(|(_, index, row)| {
                *index == menu.selected
                    && frame.selected_id == Some(row.id)
                    && frame.branch == menu.branch(row.id)
            })
    }

    fn hit(&self, point: Position) -> Option<Choice> {
        let (_, index, row) = self
            .cells
            .iter()
            .find(|(area, _, _)| area.contains(point))?;
        Some(Choice {
            owner: self.owner.clone(),
            index: *index,
            row: row.clone(),
        })
    }
}

#[derive(Clone, PartialEq, Eq, Default)]
pub(in crate::tui) struct Pointer {
    pub(in crate::tui) frame: Option<Box<Frame>>,
    pressed: Option<Position>,
    review: Option<Box<Choice>>,
    pub(super) waiting: bool,
}

impl fmt::Debug for Pointer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerPointer").finish_non_exhaustive()
    }
}

impl Pointer {
    pub(in crate::tui) fn wait_for_list(&mut self) {
        self.waiting = true;
    }

    pub(in crate::tui) fn resized(&self, size: Size) -> bool {
        self.frame
            .as_ref()
            .is_some_and(|frame| frame.owner.screen != size)
    }

    pub(in crate::tui) fn again(&self, frame: &Frame) -> bool {
        self.review.as_deref().is_some_and(|pick| {
            pick.owner == frame.owner
                && pick.index == frame.selected
                && Some(pick.row.id) == frame.selected_id
                && frame
                    .cells
                    .iter()
                    .any(|(_, i, row)| *i == pick.index && *row == pick.row)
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
}

impl Host {
    pub(super) fn interrupt_worker_pointer(&mut self, event: &Event) {
        let available = self.state.prompt_available()
            && self.state.view.mouse_capture
            && !self.state.directory_blurred;
        let Overlay::Workers(menu) = &mut self.state.overlay else {
            return;
        };
        if let Event::Mouse(mouse) = event {
            if available
                && mouse.modifiers.is_empty()
                && menu.pointer.frame.as_ref().is_some_and(|frame| {
                    frame.owner.panel.contains((mouse.column, mouse.row).into())
                })
            {
                return;
            }
        }
        if menu.pointer.pressed.is_some() {
            // A held button never transfers to the keyboard's Open or Stop.
            menu.disarm();
        } else {
            menu.pointer.review = None;
        }
    }

    pub(super) fn worker_mouse(&mut self, mouse: MouseEvent, blocked: bool) -> Vec<Effect> {
        use MouseEventKind::{Down, Moved, ScrollDown, ScrollUp, Up};
        let Overlay::Workers(menu) = &mut self.state.overlay else {
            return Vec::new();
        };
        if menu.pending.is_some() || menu.filtering() || !self.state.view.mouse_capture {
            return Vec::new();
        }
        if menu.confirm.is_some() {
            menu.disarm();
            return Vec::new();
        }
        if menu.pointer.waiting {
            menu.pointer.review = None;
            return Vec::new();
        }
        if mouse.kind == Moved && menu.pointer.pressed.is_none() {
            return Vec::new();
        }
        let mut pointer = std::mem::take(&mut menu.pointer);
        let pressed = pointer.pressed.take();
        let point = Position::new(mouse.column, mouse.row);
        let Overlay::Workers(menu) = &self.state.overlay else {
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
            if let Overlay::Workers(menu) = &mut self.state.overlay {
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
                if let Overlay::Workers(menu) = &mut self.state.overlay {
                    menu.pointer = pointer;
                }
            }
            Up(MouseButton::Left) if pressed == Some(point) => {
                if !again && !self.can_pick_worker(&pick.row) {
                    return Vec::new();
                }
                let Overlay::Workers(menu) = &mut self.state.overlay else {
                    return Vec::new();
                };
                self.state.suppress_repeat = true;
                if again {
                    return menu.pointed_inspect(pick);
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
