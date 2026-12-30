//! A staged file may share its source offset with other labels. Save
//! only the displayed bounds and source edges, never text or file data.
use super::{
    paste_pointer::{active, Pointer},
    Host,
};
use crate::tui::{
    display::TranscriptDisplay,
    state::{AppState, DraftPreview},
};
use crossterm::event::{
    MouseButton::Left,
    MouseEvent,
    MouseEventKind::{Down, Drag, Up},
};
use ratatui::{
    layout::{Rect, Size},
    Frame,
};
use std::{
    ops::Range,
    sync::Weak,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub(super) type Receipt = Pointer<Attachments>;

type Edge = (usize, usize);

#[derive(Debug)]
struct Click {
    at: Instant,
    point: (u16, u16),
    index: usize,
}

impl Click {
    fn follows(&self, earlier: &Self) -> bool {
        self.point == earlier.point
            && self.index == earlier.index
            && self
                .at
                .checked_duration_since(earlier.at)
                .is_some_and(|elapsed| elapsed <= Duration::from_millis(500))
    }
}

#[derive(Debug, PartialEq)]
struct Cell {
    area: Rect,
    start: Edge,
    end: Edge,
    file: Option<usize>,
}

impl Cell {
    fn nearest(&self, x: u16) -> Edge {
        if x - self.area.x > (self.area.width - 1) / 2 {
            self.end
        } else {
            self.start
        }
    }
}

#[derive(Debug)]
pub(in crate::tui) struct Attachments {
    revision: Weak<()>,
    batch: Uuid,
    caret: (usize, bool, Option<usize>),
    right: usize,
    selected: Option<usize>,
    area: Rect,
    mini: Option<usize>,
    quiet: bool,
    view: TranscriptDisplay,
    cells: Vec<Cell>,
    press: Option<(u16, u16)>,
    dragged: bool,
    clicked: Option<Click>,
    awaiting_paint: bool,
}

impl Attachments {
    pub(in crate::tui) fn painted<'a>(
        frame: &mut Frame,
        state: &AppState,
        area: Rect,
        preview: &DraftPreview<'_>,
        rows: impl Iterator<Item = &'a Range<usize>>,
    ) -> Option<Self> {
        if preview.attachments.is_empty()
            || !active(state)
            || state.composer_width != usize::from(area.width)
        {
            return None;
        }
        let caret = state.composer.wheel_caret()?;
        let mut cells = Vec::new();
        for (line, row) in rows.enumerate() {
            let y = area.y.checked_add(line.try_into().ok()?)?;
            if y >= area.bottom() {
                return None;
            }
            let mut x = area.x;
            let painted = super::composer_pointer::PaintedRow::new(state, &preview.chars, row)?;
            let mut at = row.start;
            while at < row.end {
                if cells.len() >= 8192 || x >= area.right() {
                    return None;
                }
                // Only a complete painted label is a file. Identical text
                // in the source is a sequence of ordinary graphemes.
                if let Some(file) = preview
                    .attachments
                    .iter()
                    .find(|file| file.label.start == at)
                {
                    let width = u16::try_from(file.label.len()).ok()?;
                    if x.checked_add(width)? > area.right() || file.label.end > row.end {
                        return None;
                    }
                    for (dx, &ch) in preview.chars[file.label.clone()].iter().enumerate() {
                        if frame
                            .buffer_mut()
                            .cell((x + dx as u16, y))?
                            .symbol()
                            .chars()
                            .ne([ch])
                        {
                            return None;
                        }
                    }
                    cells.push(Cell {
                        area: Rect::new(x, y, width, 1),
                        start: (file.source, file.right + 1),
                        end: (file.source, file.right),
                        file: Some(file.index),
                    });
                    at = file.label.end;
                    x += width;
                    continue;
                }
                let (width, end) = painted.glyph(frame, area, x, y, at)?;
                if state.view.mouse_capture {
                    cells.push(Cell {
                        area: Rect::new(x, y, width, 1),
                        start: (
                            preview.source_offset(at, false),
                            preview.label_right(at, false),
                        ),
                        end: (
                            preview.source_offset(end, true),
                            preview.label_right(end, true),
                        ),
                        file: None,
                    });
                }
                at = end;
                x += width;
            }
        }
        cells
            .iter()
            .any(|cell| cell.file.is_some())
            .then(|| Self::for_draft(state, area, caret, cells))
    }

    // A fully painted row of numbered filenames can prove the original
    // submission too. An empty cell map creates no mouse or erase target.
    pub(in crate::tui) fn file_tray(state: &AppState, area: Rect) -> Option<Self> {
        if !active(state)
            || !state.composer.is_empty()
            || !state.tab_idle()
            || state.composer_width != usize::from(area.width)
            || !state.has_files()
            || state.pending_files.has_recordings()
        {
            return None;
        }
        Some(Self::for_draft(
            state,
            area,
            state.composer.wheel_caret()?,
            Vec::new(),
        ))
    }

    fn for_draft(
        state: &AppState,
        area: Rect,
        caret: (usize, bool, Option<usize>),
        cells: Vec<Cell>,
    ) -> Self {
        Self {
            revision: state.composer.projection_revision(),
            batch: state.pending_files.batch_id(),
            caret,
            right: state.composer.attachment_right(),
            selected: state.selected_attachment(),
            area,
            mini: state.mini_replay,
            quiet: state.mini_quiet,
            view: state.view,
            cells,
            press: None,
            dragged: false,
            clicked: None,
            awaiting_paint: false,
        }
    }

    fn same_draft(&self, state: &AppState) -> bool {
        active(state)
            && state.view == self.view
            && state.mini_replay == self.mini
            && state.mini_quiet == self.quiet
            && state.composer_width == usize::from(self.area.width)
            && state.pending_files.batch_id() == self.batch
            && state.composer.wheel_caret() == Some(self.caret)
            && state.composer.attachment_right() == self.right
            && state.selected_attachment() == self.selected
            && self.revision.ptr_eq(&state.composer.projection_revision())
    }

    fn current(&self, state: &AppState) -> bool {
        !self.cells.is_empty()
            && self.same_draft(state)
            && state.inline_attachments(state.composer_width)
    }

    fn hit(&self, (x, y): (u16, u16)) -> Option<Edge> {
        self.cells
            .iter()
            .find(|cell| cell.area.contains((x, y).into()))
            .map(|cell| cell.nearest(x))
    }
}

impl Host {
    pub(super) fn all_files_painted(&self, frame: &Receipt) -> bool {
        let labels = &frame.labels;
        let count = self.state.pending_files.iter().len();
        if count == 0
            || labels.batch.is_nil()
            || labels.awaiting_paint
            || labels.press.is_some()
            || labels.dragged
            || labels.selected.is_some()
            || !frame.current(self)
            || !labels.same_draft(&self.state)
        {
            return false;
        }
        if !self.state.inline_attachments(self.state.composer_width) {
            return labels.cells.is_empty();
        }
        labels.cells.len() == count
            && (0..count).all(|idx| labels.cells.iter().any(|cell| cell.file == Some(idx)))
    }

    /// A stale Delete aimed at a label must not fall through into the
    /// underlying text when a pending batch or owner was just replaced.
    pub(super) fn stale_attachment_erase(
        &self,
        receipt: &Receipt,
        key: crossterm::event::KeyEvent,
    ) -> bool {
        use crate::tui::keymap::Action;
        use crossterm::event::{KeyCode, KeyModifiers};
        if !self.state.overlay.is_none()
            || !self.state.prompt_available()
            || self.state.leader_pending()
        {
            return false;
        }
        let forward = match self.state.keymap.editor_binding(key) {
            Some(Action::Backspace) => false,
            Some(Action::Delete) => true,
            None if self.state.keymap.unassigned(key) => match key.code {
                KeyCode::Delete | KeyCode::Backspace
                    if (key.modifiers - KeyModifiers::SHIFT).is_empty() =>
                {
                    key.code == KeyCode::Delete
                }
                KeyCode::Char('d' | 'D') if key.modifiers == KeyModifiers::CONTROL => true,
                _ => return false,
            },
            _ => return false,
        };
        let labels = &receipt.labels;
        let caret = (labels.caret.0, labels.right);
        (labels.selected.is_some()
            || labels.cells.iter().any(|cell| {
                cell.file.is_some()
                    && if forward {
                        cell.start == caret
                    } else {
                        cell.end == caret
                    }
            }))
            && (!receipt.current(self) || !labels.current(&self.state))
    }

    pub(super) fn paint_attachment_pointer(&mut self, screen: Size, map: Option<Attachments>) {
        let prior = self.attachment_pointer.take();
        let Some(mut labels) = map else { return };
        if let Some(old) = prior.filter(|old| {
            old.screen == screen
                && old.labels.area == labels.area
                && old.labels.cells == labels.cells
                && old.current(self)
                && old.labels.current(&self.state)
        }) {
            labels.press = old.labels.press;
            labels.dragged = old.labels.dragged;
            labels.clicked = old.labels.clicked;
        }
        self.attachment_pointer = Pointer::bind(self, screen, labels);
    }

    pub(super) fn point_at_file(&mut self, mut receipt: Box<Receipt>, mouse: MouseEvent) -> bool {
        let labels = &mut receipt.labels;
        let point = (mouse.column, mouse.row);
        let press = labels.press.take();
        let here = labels.hit(point);
        if labels.awaiting_paint {
            return here.is_some();
        }
        if !self.state.view.mouse_capture
            || !mouse.modifiers.is_empty()
            || !matches!(mouse.kind, Down(Left) | Drag(Left) | Up(Left))
            || (press.is_none() && here.is_none())
        {
            receipt.labels.clicked = None;
            self.attachment_pointer = Some(receipt);
            return false;
        }
        if !receipt.current(self) || !receipt.labels.current(&self.state) {
            return true;
        }
        match (mouse.kind, press, here) {
            (Down(Left), None, Some(_)) | (Drag(Left), Some(_), Some(_)) => {
                receipt.labels.dragged = press.is_some();
                if press.is_some()
                    || receipt
                        .labels
                        .clicked
                        .as_ref()
                        .is_some_and(|last| last.point != point)
                {
                    receipt.labels.clicked = None;
                }
                receipt.labels.press = press.or(Some(point));
                self.attachment_pointer = Some(receipt);
            }
            (Up(Left), Some(start), Some(to)) => {
                let Some((from, _)) = receipt.labels.hit(start) else {
                    return true;
                };
                if !self.wheel_owner(receipt.tab.id) {
                    return true;
                }
                let file = receipt
                    .labels
                    .cells
                    .iter()
                    .find(|cell| cell.area.contains(point.into()))
                    .and_then(|cell| cell.file);
                if let Some(index) = file.filter(|_| start == point && !receipt.labels.dragged) {
                    let click = Click {
                        at: Instant::now(),
                        point,
                        index,
                    };
                    if receipt
                        .labels
                        .clicked
                        .as_ref()
                        .is_some_and(|prior| click.follows(prior))
                    {
                        self.state.point_at_label(index, true, true);
                        return true;
                    }
                    self.state.composer.point_at_attachment(from, to);
                    // The first release moved the caret and can reflow the
                    // viewport. Only carry the timestamp across a matching
                    // fresh frame with the same cells and owner.
                    if let Some(caret) = self.state.composer.wheel_caret() {
                        receipt.labels.caret = caret;
                        receipt.labels.right = self.state.composer.attachment_right();
                        receipt.labels.selected = None;
                        receipt.labels.clicked = Some(click);
                        receipt.labels.awaiting_paint = true;
                        self.attachment_pointer = Some(receipt);
                    }
                } else {
                    self.state.composer.point_at_attachment(from, to);
                }
            }
            _ => {}
        }
        true
    }

    pub(super) fn review_file_from_key(
        &mut self,
        receipt: &Receipt,
        session: Uuid,
        index: usize,
        batch: Uuid,
        forward: bool,
    ) {
        if receipt.tab.id == session
            && receipt.labels.batch == batch
            && receipt.labels.press.is_none()
            && !receipt.labels.awaiting_paint
            && receipt.current(self)
            && receipt.labels.current(&self.state)
            && receipt
                .labels
                .cells
                .iter()
                .any(|cell| cell.file == Some(index))
            && self.state.review_file_index(forward) == Some(index)
            && self.wheel_owner(session)
        {
            self.review_staged_file(session, index, batch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_release_needs_same_cell_label_and_a_recent_monotone_clock() {
        let at = Instant::now();
        let first = Click {
            at,
            point: (5, 9),
            index: 1,
        };
        let second = Click {
            at: at + Duration::from_millis(500),
            ..first
        };
        assert!(second.follows(&first));
        assert!(!first.follows(&second));
        assert!(!Click {
            at: at + Duration::from_millis(501),
            ..first
        }
        .follows(&first));
        assert!(!Click {
            point: (4, 9),
            ..second
        }
        .follows(&first));
        assert!(!Click { index: 0, ..second }.follows(&first));
    }
}
