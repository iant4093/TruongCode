//! Project a selected source range onto visible rows. No text enters the
//! transcript or terminal scrollback from this renderer.
use super::{
    AppState, Frame, Line, Paragraph, Position, Rect, Span, Style, Theme, MAX_COMPOSER_ROWS,
};

pub(super) fn draw(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme, focused: bool) {
    let width = usize::from(area.width);
    let layout = state.editor_layout(width);
    let visible = usize::from(area.height).clamp(1, MAX_COMPOSER_ROWS);
    let top = layout.row.saturating_sub(visible - 1);
    let plain = Style::new().fg(theme.text).bg(theme.ink);
    let selected = plain.bg(theme.selection_bg);
    let chars = &layout.preview.chars;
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
            // A two-cell grapheme cannot fit in a one-column terminal.
            // Keep its selection and caret visible without changing the draft.
            if width == 1 && Span::raw(&text).width() > width {
                spans.push(Span::styled("…", style));
            } else {
                spans.push(Span::styled(text, style));
            }
        };
        if let Some(range) = &layout.preview.selected {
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
}
