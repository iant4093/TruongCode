//! Pointer navigation over the private queue. Paint receipts contain
//! bounded row indices and geometry, never prompt text.
use super::{AppState, Overlay, QueueMenu, Uuid};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Frame {
    rows: Rect,
    preview: Rect,
    start: usize,
    indices: Vec<usize>,
    total: usize,
    selected: usize,
    selection_id: Uuid,
    offset: usize,
    end: usize,
    mini: Option<usize>,
}

pub(in crate::tui) enum Gesture {
    Press,
    Select(usize),
    Preview(usize),
}

impl Frame {
    pub(in crate::tui) fn painted(
        state: &AppState,
        menu: &QueueMenu,
        rows: Rect,
        preview: Rect,
        start: usize,
        end: usize,
    ) -> Option<Box<Self>> {
        if rows.width < 36 || rows.height == 0 || preview.height == 0 || !menu.browsing(state) {
            return None;
        }
        let indices = menu
            .matches
            .get(start..start + usize::from(rows.height))?
            .to_vec();
        Some(Box::new(Self {
            rows,
            preview,
            start,
            indices,
            total: menu.matches.len(),
            selected: menu.selected,
            selection_id: menu.selection_id,
            offset: menu.offset,
            end,
            mini: state.mini_replay,
        }))
    }

    pub(in crate::tui) fn gesture(
        &self,
        mouse: MouseEvent,
        pressed: Option<(u16, u16)>,
    ) -> Option<Gesture> {
        use MouseEventKind::{Down, ScrollDown, ScrollUp, Up};
        let point = (mouse.column, mouse.row);
        if !mouse.modifiers.is_empty() {
            return None;
        }
        if self.preview.contains(point.into()) && pressed.is_none() {
            let offset = self.offset.min(self.end);
            let next = match mouse.kind {
                ScrollUp => offset.saturating_sub(1),
                ScrollDown => (offset + 1).min(self.end),
                _ => return None,
            };
            return (next != offset).then_some(Gesture::Preview(next));
        }
        if !self.rows.contains(point.into()) {
            return None;
        }
        match mouse.kind {
            Down(MouseButton::Left) if pressed.is_none() => Some(Gesture::Press),
            Up(MouseButton::Left) if pressed == Some(point) => {
                let index = self.start + usize::from(mouse.row - self.rows.y);
                Some(Gesture::Select(index))
            }
            ScrollUp if pressed.is_none() => Some(Gesture::Select(
                self.selected.checked_sub(1).unwrap_or(self.total - 1),
            )),
            ScrollDown if pressed.is_none() => {
                Some(Gesture::Select((self.selected + 1) % self.total))
            }
            _ => None,
        }
    }
}

impl QueueMenu {
    pub(in crate::tui) fn browsing(&self, state: &AppState) -> bool {
        state.prompt_available()
            && state.view.mouse_capture
            && !state.directory_blurred
            && !state.selection.active()
            && state.worker_parent.is_none()
            && state.session_id == Some(self.session)
            && state.followups.revision() == self.revision
            && state.followups.reserved_row(self.session) == self.reserved
            && !self.filter_rejected
            && !self.click_wait
            && !self.deleting
            && self.ticket.is_none()
            && self.review.is_none()
            && self.selection().is_some()
    }

    pub(in crate::tui) fn point_with(&mut self, gesture: Gesture) {
        match gesture {
            Gesture::Press => return,
            Gesture::Select(index) => {
                self.reset_selection();
                self.selected = index;
            }
            Gesture::Preview(offset) => {
                self.disarm_steer();
                self.selection_id = Uuid::new_v4();
                self.offset = offset;
            }
        }
        // Even an immediate Enter belongs to the preceding frame.
        self.click_wait = true;
    }
}

impl AppState {
    pub(in crate::tui) fn queue_list_frame(&self) -> Option<&Frame> {
        let Overlay::Queue(menu) = &self.overlay else {
            return None;
        };
        let frame = menu.pointer.as_deref()?;
        (menu.browsing(self)
            && self.mini_replay == frame.mini
            && frame.selected == menu.selected
            && frame.selection_id == menu.selection_id
            && frame.offset == menu.offset
            && frame.total == menu.matches.len()
            && menu
                .matches
                .get(frame.start..frame.start + frame.indices.len())
                == Some(frame.indices.as_slice()))
        .then_some(frame)
    }
}
