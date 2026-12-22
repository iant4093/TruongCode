//! Optional chat context for an open diff. Paging here must never move
//! the source cursor or the transcript behind the review.

use super::Menu;
use crossterm::event::{MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

#[derive(Clone, Copy, Default, PartialEq)]
pub(in crate::tui) struct Pane {
    pub(in crate::tui) enabled: bool,
    pub(in crate::tui) back: usize,
    pub(in crate::tui) max: usize,
    pub(in crate::tui) area: Option<Rect>,
}

impl Pane {
    pub(super) fn invalidate(&mut self) {
        self.area = None;
    }

    pub(super) fn page(&mut self, down: bool) {
        if let Some(area) = self.area.filter(|_| self.enabled) {
            self.scroll(down, usize::from(area.height.saturating_sub(3)));
        }
    }

    fn scroll(&mut self, down: bool, amount: usize) {
        self.back = if down {
            self.back.saturating_sub(amount)
        } else {
            self.back.saturating_add(amount).min(self.max)
        };
    }
}

impl Menu {
    pub(in crate::tui) fn chat_pointer(&mut self, event: MouseEvent) -> bool {
        if !matches!(
            event.kind,
            MouseEventKind::Down(_) | MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) {
            return false;
        }
        let Some(area) = self.chat.area.filter(|_| self.chat.enabled) else {
            return false;
        };
        if !area.contains(Position::new(event.column, event.row)) {
            return false;
        }
        if event.modifiers.is_empty()
            && !self.help
            && self.confirm.is_none()
            && self.choice.is_none()
            && self.filter.is_none()
            && self.bases.is_none()
            && self.pending.is_none()
            && self.loading.is_none()
        {
            match event.kind {
                MouseEventKind::ScrollUp => self.chat.scroll(false, 3),
                MouseEventKind::ScrollDown => self.chat.scroll(true, 3),
                _ => {}
            }
        }
        // A pointer event on the chat must not confirm, dismiss or scroll
        // any of the file, source or branch controls.
        true
    }
}
