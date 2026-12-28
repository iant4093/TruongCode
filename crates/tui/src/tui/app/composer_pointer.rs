//! A drag is a preview until its exact highlighted end cell is released.
//! Keep source offsets, never a second copy of the draft or clipboard.
use super::{
    paste_pointer::{eligible, Pointer},
    Host, NoticeKind,
};
use crate::tui::{clipboard::MAX_BYTES, display::TranscriptDisplay, state::AppState};
use crossterm::event::{
    MouseButton::Left,
    MouseEvent,
    MouseEventKind::{Down, Drag, Up},
};
use ratatui::{
    layout::{Rect, Size},
    text::Span,
    Frame,
};
use std::{ops::Range, sync::Weak};
use zeroize::Zeroizing;

pub(in crate::tui) type Receipt = Pointer<Grid>;

/// Verify the actual frame before allowing a gesture. Several separately
/// drawn emoji components may represent a single source grapheme.
pub(super) struct PaintedRow<'a> {
    source: &'a [char],
    end: usize,
    groups: Vec<(Range<usize>, usize)>,
}

impl<'a> PaintedRow<'a> {
    pub(super) fn new(state: &AppState, source: &'a [char], row: &Range<usize>) -> Option<Self> {
        let groups = state.wide_groups(source.get(row.clone())?, row.start);
        Some(Self {
            source,
            end: row.end,
            groups,
        })
    }
    pub(super) fn glyph(
        &self,
        frame: &mut Frame,
        area: Rect,
        x: u16,
        y: u16,
        at: usize,
    ) -> Option<(u16, usize)> {
        let group = self
            .groups
            .binary_search_by_key(&at, |(span, _)| span.start)
            .ok()
            .map(|n| &self.groups[n]);
        let mut left = x;
        let mut start = at;
        loop {
            if left >= area.right() {
                return None;
            }
            let symbol = frame.buffer_mut().cell((left, y))?.symbol();
            let width = u16::try_from(Span::raw(symbol).width()).ok()?;
            let end = start.checked_add(symbol.chars().count())?;
            left = left.checked_add(width)?;
            if width == 0
                || left > area.right()
                || end > self.end
                || !symbol
                    .chars()
                    .eq(self.source.get(start..end)?.iter().copied())
            {
                return None;
            }
            let Some((span, total)) = group else {
                return Some((width, end));
            };
            if end >= span.end {
                let drawn = left - x;
                return (end == span.end && usize::from(drawn) == *total).then_some((drawn, end));
            }
            start = end;
        }
    }
}

#[derive(Debug)]
pub(in crate::tui) struct Grid {
    revision: Weak<()>,
    caret: (usize, bool, Option<usize>),
    area: Rect,
    mini: Option<usize>,
    quiet: bool,
    view: TranscriptDisplay,
    cells: Vec<(Rect, Range<usize>)>,
    drag: Option<Gesture>,
}

#[derive(Debug)]
struct Gesture {
    anchor: usize,
    head: usize,
    painted: bool,
}

impl Grid {
    fn revision(state: &AppState, area: Rect) -> Option<Weak<()>> {
        if !eligible(state)
            || !state.selectable_chat()
            || state.has_files()
            || state.composer_width != usize::from(area.width)
        {
            return None;
        }
        state.composer.drag_revision()
    }

    fn current(&self, state: &AppState) -> bool {
        self.view == state.view
            && self.mini == state.mini_replay
            && self.quiet == state.mini_quiet
            && state.composer.wheel_caret() == Some(self.caret)
            && Self::revision(state, self.area).is_some_and(|r| self.revision.ptr_eq(&r))
    }

    pub(in crate::tui) fn painted<'a>(
        frame: &mut Frame,
        state: &AppState,
        area: Rect,
        rows: impl Iterator<Item = &'a Range<usize>>,
    ) -> Option<Self> {
        let revision = Self::revision(state, area)?;
        let caret = state.composer.wheel_caret()?;
        let mut cells = Vec::new();
        // Ratatui has already segmented and painted the row. Match each
        // grapheme back to its exact source. An elision, a control drawn
        // as a space or a clipped glyph invalidates the entire map.
        for (line, row) in rows.enumerate() {
            let y = area.y.checked_add(line.try_into().ok()?)?;
            if y >= area.bottom() {
                return None;
            }
            let mut x = area.x;
            let painted = PaintedRow::new(state, state.composer.chars(), row)?;
            let mut start = row.start;
            while start < row.end {
                let (width, end) = painted.glyph(frame, area, x, y, start)?;
                cells.push((Rect::new(x, y, width, 1), start..end));
                x += width;
                start = end;
            }
        }
        (cells.len() >= 2).then_some(Self {
            revision,
            caret,
            area,
            mini: state.mini_replay,
            quiet: state.mini_quiet,
            view: state.view,
            cells,
            drag: None,
        })
    }

    fn span(&self, drag: &Gesture) -> Option<Range<usize>> {
        let lo = drag.anchor.min(drag.head);
        let hi = drag.anchor.max(drag.head);
        (lo != hi).then_some(self.cells.get(lo)?.1.start..self.cells.get(hi)?.1.end)
    }
}

impl AppState {
    pub(in crate::tui) fn drag_preview(&self, area: Rect) -> Option<Range<usize>> {
        let receipt = self.composer_pointer.as_ref()?;
        let grid = &receipt.labels;
        let drag = grid.drag.as_ref()?;
        if self.session_id != Some(receipt.tab.id) || grid.area != area || !grid.current(self) {
            return None;
        }
        grid.span(drag)
    }

    pub(super) fn has_drag_highlight(&self) -> bool {
        self.composer_pointer
            .as_ref()
            .is_some_and(|p| p.labels.drag.as_ref().is_some_and(|g| g.painted))
    }

    pub(super) fn awaiting_drag_highlight(&self) -> bool {
        self.view.copy_on_select
            && self.composer_pointer.as_ref().is_some_and(|p| {
                p.labels
                    .drag
                    .as_ref()
                    .is_some_and(|g| g.head != g.anchor && !g.painted)
            })
    }
}

impl Host {
    pub(super) fn paint_composer_grid(&mut self, screen: Size, grid: Option<Grid>) {
        let prior = self.state.composer_pointer.take();
        let Some(grid) = grid else { return };
        if let Some(mut prior) = prior.filter(|p| {
            p.screen == screen
                && p.labels.area == grid.area
                && p.labels.cells == grid.cells
                && p.current(self)
                && p.labels.current(&self.state)
        }) {
            if let Some(drag) = &mut prior.labels.drag {
                drag.painted = drag.anchor != drag.head;
            }
            self.state.composer_pointer = Some(prior);
        } else {
            self.state.composer_pointer = Receipt::bind(self, screen, grid);
        }
    }

    pub(super) async fn composer_drag(
        &mut self,
        mut receipt: Box<Receipt>,
        mouse: MouseEvent,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) -> bool {
        // Retire the previous gesture even when the terminal lost its Up.
        // Never consume a press meant for a newer foreground surface.
        let prior = receipt.labels.drag.take();
        if !receipt.current(self) || !receipt.labels.current(&self.state) {
            return false;
        }
        let hit = receipt
            .labels
            .cells
            .iter()
            .position(|(rect, _)| rect.contains((mouse.column, mouse.row).into()));
        let Some(index) = hit.filter(|_| mouse.modifiers.is_empty()) else {
            self.state.composer_pointer = Some(receipt);
            return false;
        };
        match (mouse.kind, prior) {
            (Down(Left), _) => {
                receipt.labels.drag = Some(Gesture {
                    anchor: index,
                    head: index,
                    painted: false,
                });
            }
            (Drag(Left), Some(mut drag)) => {
                if index != drag.head {
                    drag.head = index;
                    drag.painted = false;
                }
                receipt.labels.drag = Some(drag);
            }
            (Up(Left), Some(drag)) if drag.head == index && drag.painted => {
                if let Some(span) = receipt.labels.span(&drag) {
                    self.finish_composer_drag(span, drag.anchor < drag.head, send)
                        .await;
                }
                return true;
            }
            (Up(Left), Some(_)) => {}
            _ => {
                self.state.composer_pointer = Some(receipt);
                return false;
            }
        }
        self.state.composer_pointer = Some(receipt);
        true
    }

    async fn finish_composer_drag(
        &mut self,
        span: Range<usize>,
        forward: bool,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) {
        if !self.wheel_owner(self.session_id) {
            return;
        }
        let Ok(guard) = self.copy_guard() else { return };
        let body = Zeroizing::new(self.state.composer.text());
        if body.len() > MAX_BYTES || !guard.automatic(&body) {
            return;
        }
        let Some(chars) = self.state.composer.chars().get(span.clone()) else {
            return;
        };
        let selected = Zeroizing::new(chars.iter().collect::<String>());
        if !guard.automatic(&selected) {
            return;
        }
        self.state.composer.select_drag(span, forward);
        if self.state.view.copy_on_select {
            let (kind, note) = match send(&selected).await {
                Ok(note) => (NoticeKind::Info, note),
                Err(_) => (NoticeKind::Error, "Clipboard unavailable."),
            };
            self.state.push_notice(kind, note);
        }
    }
}
