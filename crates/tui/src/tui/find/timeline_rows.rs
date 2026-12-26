//! Selection is bound to actual list cells. Neither a press nor release
//! can jump to a prompt, open its review, or approve anything.
use crate::tui::state::{AppState, Overlay};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Rows {
    body: Rect,
    start: usize,
    indices: Vec<usize>,
    selected: usize,
}

impl Rows {
    pub(in crate::tui) fn new(
        inner: Rect,
        start: usize,
        indices: &[usize],
        selected: usize,
    ) -> Self {
        let count = usize::from(inner.height.saturating_sub(1));
        let indices = indices.iter().copied().skip(start).take(count).collect();
        Self {
            body: Rect::new(
                inner.x,
                inner.y.saturating_add(1),
                inner.width,
                inner.height.saturating_sub(1),
            ),
            start,
            indices,
            selected,
        }
    }

    fn hit(&self, mouse: MouseEvent, items: &[usize], selected: usize) -> Option<usize> {
        if selected != self.selected
            || items.get(self.start..self.start + self.indices.len())
                != Some(self.indices.as_slice())
            || !self.body.contains((mouse.column, mouse.row).into())
        {
            return None;
        }
        let offset = usize::from(mouse.row - self.body.y);
        (offset < self.indices.len()).then_some(self.start + offset)
    }
}

#[derive(Clone, PartialEq, Default)]
pub(in crate::tui) struct Pointer {
    rows: Option<Box<Rows>>,
    pressed: Option<(u16, u16)>,
}

impl Pointer {
    pub(in crate::tui) fn bind(&mut self, rows: Option<Box<Rows>>) {
        if rows != self.rows {
            self.pressed = None;
            self.rows = rows;
        }
    }

    pub(in crate::tui) fn release(&mut self) {
        self.pressed = None;
    }

    fn choose(&mut self, event: MouseEvent, items: &[usize], selected: usize) -> Option<usize> {
        let pressed = self.pressed.take();
        let position = self.rows.as_ref()?.hit(event, items, selected)?;
        if !event.modifiers.is_empty() {
            return None;
        }
        let point = (event.column, event.row);
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => self.pressed = Some(point),
            MouseEventKind::Up(MouseButton::Left) if pressed == Some(point) => {
                return Some(position)
            }
            _ => {}
        }
        None
    }
}

impl AppState {
    pub(in crate::tui) fn timeline_pick(&mut self, event: MouseEvent, blocked: bool) -> bool {
        let valid = !blocked
            && self.view.mouse_capture
            && self
                .timeline_menu()
                .is_some_and(|menu| menu.review.is_none() && menu.current(self));
        let Overlay::Navigation {
            timeline: Some(menu),
            matches,
            selected,
            ..
        } = &mut self.overlay
        else {
            return false;
        };
        if !valid {
            menu.pointer.bind(None);
            return false;
        }
        if let Some(position) = menu.pointer.choose(event, matches, *selected) {
            menu.invalidate_rows();
            *selected = position;
            self.invalidate_navigation_page();
            return true;
        }
        false
    }

    pub(in crate::tui) fn timeline_time(&self, index: usize, width: usize) -> Option<String> {
        let menu = self.timeline_menu()?;
        if width < 52
            || !menu.current(self)
            || !menu.allowed.contains(&index)
            || self.partial_prompts.contains(&index)
            || self.prompt_folded(index)
            || self.media_history.contains(index)
        {
            return None;
        }
        let id = self.prompt_rows.get(&index)?;
        let &(recorded, millis) = self.prompt_times.get(id)?;
        if id.is_nil() || recorded != index {
            return None;
        }
        let time = crate::cli::format_utc_millis(millis);
        if time.len() != 20 || time.starts_with('-') {
            return None;
        }
        let start = if width < 74 { 11 } else { 0 };
        Some(format!("{} UTC", time.get(start..16)?))
    }
}
