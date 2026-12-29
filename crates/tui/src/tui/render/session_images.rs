//! Reserve image rows with the text layout, then ask for pixels only for
//! complete cells inside the painted viewport. Decoding cannot move Find,
//! a selected tool, or the top line as it finishes.
use super::{
    media::render_thumbnail, AppState, Frame, Line, Paragraph, Rect, Theme, TranscriptEntry,
};
use crate::tui::{
    media::Source,
    thumbnail::session::{Painted, Status, MAX_VISIBLE},
};
use opencode_core::image::MAX_TOOL_RESULT_IMAGES;

const ROWS: usize = 4;
const WIDTH: usize = 16;

/// Use the rendered rectangle, not the slot. Centering margins and
/// transparent padding are inert in both the composer and transcript.
pub(super) fn painted_cells(frame: &mut Frame, rect: Rect, theme: &Theme) -> Vec<(u16, u16)> {
    let mut cells = Vec::new();
    for y in rect.top()..rect.bottom() {
        for x in rect.left()..rect.right() {
            let cell = &frame.buffer_mut()[(x, y)];
            if cell.symbol() == "▀" && (cell.fg != theme.surface || cell.bg != theme.surface) {
                cells.push((x, y));
            }
        }
    }
    cells
}

struct Slot {
    row: usize,
    column: usize,
    source: Source,
}

#[derive(Default)]
pub(super) struct Layout(Vec<Slot>);

impl Layout {
    pub(super) fn reserve(
        &mut self,
        state: &AppState,
        index: usize,
        width: usize,
        lines: &mut Vec<Line<'static>>,
    ) {
        if width < WIDTH + 4 || !state.session_image_layout() {
            return;
        }
        let images = match state.transcript.get(index) {
            Some(TranscriptEntry::User { .. }) => 1,
            Some(TranscriptEntry::Tool(card)) => card.images.len().min(MAX_TOOL_RESULT_IMAGES),
            _ => return,
        };
        let columns = (width - 4) / WIDTH;
        let mut shown = 0;
        for image in 0..images {
            let source = if matches!(&state.transcript[index], TranscriptEntry::User { .. }) {
                Source::User(index)
            } else {
                Source::Tool(index, image)
            };
            if !state.session_image_available(source) {
                continue;
            }
            let column = shown % columns;
            if column == 0 {
                lines.resize_with(lines.len() + ROWS, Line::default);
            }
            self.0.push(Slot {
                row: lines.len() - ROWS,
                column: 4 + column * WIDTH,
                source,
            });
            shown += 1;
        }
    }

    pub(super) fn paint(
        &self,
        frame: &mut Frame,
        area: Rect,
        state: &AppState,
        theme: &Theme,
        top: usize,
    ) -> (Vec<Source>, Vec<Painted>) {
        let mut visible = Vec::new();
        let mut hits = Vec::new();
        let Some(cache) = state
            .session_images
            .as_ref()
            .filter(|cache| cache.current(state))
        else {
            return (visible, hits);
        };
        let end = top.saturating_add(usize::from(area.height));
        let first = self.0.partition_point(|slot| slot.row < top);
        for slot in &self.0[first..] {
            if slot.row + ROWS > end {
                break;
            }
            let rect = Rect::new(
                area.x + slot.column as u16,
                area.y + (slot.row - top) as u16,
                WIDTH as u16 - 1,
                ROWS as u16,
            );
            if visible.len() < MAX_VISIBLE {
                visible.push(slot.source);
                match cache.preview(state, slot.source) {
                    Some(Status::Ready(image)) => {
                        let bounds = render_thumbnail(frame, rect, image, theme);
                        if state.selectable_chat() {
                            let cells = painted_cells(frame, bounds, theme);
                            if let Some(hit) = Painted::new(state, slot.source, image, cells) {
                                hits.push(hit);
                            }
                        }
                        continue;
                    }
                    None | Some(Status::Pending(_)) => continue,
                    Some(Status::Unavailable) => {}
                }
            }
            let key = state
                .session_media_key()
                .filter(|key| ratatui::text::Span::raw(key).width() <= usize::from(rect.width))
                .unwrap_or_else(|| {
                    if state.media_command_present() {
                        "Ctrl+P media"
                    } else {
                        "Unavailable"
                    }
                    .into()
                });
            frame.render_widget(Paragraph::new(key).style(theme.muted_style()), rect);
        }
        (visible, hits)
    }
}
