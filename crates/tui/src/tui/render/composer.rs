//! Project a selected source range onto visible rows. No text enters the
//! transcript or terminal scrollback from this renderer.
use super::{
    composer_row_limit, AppState, ComposerTargets, Frame, Line, Paragraph, Position, Rect, Span,
    Style, Theme,
};
use crate::tui::app::attachment_pointer::Attachments;
use crate::tui::app::{composer_pointer::Grid, paste_pointer::Labels as PasteLabels};

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
    focused: bool,
) -> Option<Box<ComposerTargets>> {
    let width = usize::from(area.width);
    let layout = state.editor_layout(width);
    let visible = usize::from(area.height).clamp(1, composer_row_limit(state));
    let top = layout.row.saturating_sub(visible - 1);
    let plain = Style::new().fg(theme.text).bg(theme.ink);
    let selected = plain.bg(theme.selection_bg);
    let selected_file = state.selected_attachment();
    let chars = &layout.preview.chars;
    let highlight = layout
        .preview
        .selected
        .clone()
        .or_else(|| focused.then(|| state.drag_preview(area)).flatten());
    let mut lines = Vec::new();
    for row in layout.rows.iter().skip(top).take(visible) {
        let mut spans = Vec::new();
        let mut push = |start: usize, end: usize, style: Style| {
            if start >= end {
                return;
            }
            let text = chars[start..end]
                .iter()
                .map(|&c| if c.is_control() { ' ' } else { c })
                .collect::<String>();
            state.paint_draft_text(text, style, width, &mut spans);
        };
        if let Some(range) = &highlight {
            let start = range.start.clamp(row.start, row.end);
            let end = range.end.clamp(row.start, row.end);
            push(row.start, start, plain);
            push(start, end, selected);
            push(end, row.end, plain);
            // Show selected line breaks even on otherwise empty rows.
            if range.contains(&row.end)
                && chars.get(row.end) == Some(&'\n')
                && spans.iter().map(Span::width).sum::<usize>() < width
            {
                spans.push(Span::styled(" ", selected));
            }
        } else if !layout.preview.attachments.is_empty() {
            let mut start = row.start;
            for file in &layout.preview.attachments {
                let label = &file.label;
                if label.start >= row.start && label.end <= row.end {
                    push(start, label.start, plain);
                    let style = if Some(file.index) == selected_file {
                        selected
                    } else {
                        theme.keycap()
                    };
                    push(label.start, label.end, style);
                    start = label.end;
                }
            }
            push(start, row.end, plain);
        } else {
            push(row.start, row.end, plain);
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), area);
    if focused {
        frame.set_cursor_position(Position::new(
            area.x + layout.column.min(width.saturating_sub(1)) as u16,
            area.y + (layout.row - top) as u16,
        ));
    }
    if !focused {
        return None;
    }
    let multiline = layout.rows.len() > 1;
    let Some(mut labels) = (!layout.preview.folds.is_empty())
        .then(|| PasteLabels::new(state, area))
        .flatten()
    else {
        let grid = Grid::painted(
            frame,
            state,
            area,
            layout.rows.iter().skip(top).take(visible),
        );
        let attachments = Attachments::painted(
            frame,
            state,
            area,
            &layout.preview,
            layout.rows.iter().skip(top).take(visible),
        );
        return ComposerTargets::painted(state, area, multiline, None, grid, attachments);
    };
    // Only complete, single-row labels are actionable. Derive hits from
    // mark ranges and the exact same row layout, never by parsing text.
    for (line, row) in layout.rows.iter().skip(top).take(visible).enumerate() {
        let mut start = row.start;
        let mut x = 0;
        for (label, source) in &layout.preview.folds {
            if label.start < row.start || label.end > row.end {
                continue;
            }
            x += state.draft_width(&chars[start..label.start]);
            let end = x + label.len();
            if end > width || line >= usize::from(area.height) {
                break;
            }
            let rect = Rect::new(
                area.x + x as u16,
                area.y + line as u16,
                label.len() as u16,
                1,
            );
            // A combining mark or wide grapheme at the boundary can
            // change the terminal's actual cell projection.
            if chars[label.clone()].iter().enumerate().all(|(i, c)| {
                frame
                    .buffer_mut()
                    .cell((rect.x + i as u16, rect.y))
                    .is_some_and(|cell| cell.symbol().chars().eq([*c]))
            }) {
                labels.rows.push((rect, source.clone()));
            }
            start = label.end;
            x = end;
        }
    }
    ComposerTargets::painted(
        state,
        area,
        multiline,
        (!labels.rows.is_empty()).then_some(labels),
        None,
        None,
    )
}

/// Only coordinates from the previous paint. Never keep a copy of a draft.
#[derive(Debug, Default, Clone)]
pub(in crate::tui) struct EmojiCells {
    pub(super) area: Rect,
    covered: std::collections::BTreeSet<(u16, u16)>,
    marked: std::collections::BTreeSet<(u16, u16)>,
}

// A legacy terminal can draw additional cells even for a single cluster.
// Repaint released spaces once when the glyph disappears. Never paint
// extra blanks into a visible emoji or change the logical cursor width.
pub(super) fn clear_released_cells(buffer: &mut ratatui::buffer::Buffer, state: &mut AppState) {
    use ratatui::buffer::CellDiffOption;
    let area = state.emoji_cells.area;
    let mut covered = std::collections::BTreeSet::new();
    if !state.view.wide_emoji && !state.composer.chars().is_empty() {
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                let Some(cell) = buffer.cell((x, y)) else {
                    continue;
                };
                let extra = state.excess_emoji_cells(cell.symbol());
                if extra == 0 {
                    continue;
                }
                for next in (x.saturating_add(2)..area.right()).take(extra) {
                    if buffer.cell((next, y)).is_none_or(|c| c.symbol() != " ") {
                        break;
                    }
                    covered.insert((next, y));
                }
            }
        }
    }
    let previous = &mut state.emoji_cells;
    // An explicit one-cell width on a blank is visually identical, but
    // toggling the marker forces Ratatui to emit the otherwise equal cell.
    // Keep its previous value if a glyph immediately reappears there.
    previous
        .marked
        .retain(|pos| previous.covered.contains(pos) || covered.contains(pos));
    for &pos in previous.covered.difference(&covered) {
        if !previous.marked.remove(&pos) {
            previous.marked.insert(pos);
        }
    }
    previous.marked.retain(|&pos| {
        let Some(c) = buffer.cell_mut(pos) else {
            return false;
        };
        if c.symbol() != " " || c.diff_option != CellDiffOption::None {
            return false;
        }
        c.set_diff_option(CellDiffOption::ForcedWidth(std::num::NonZeroU16::MIN));
        true
    });
    previous.covered = covered;
}
