//! The excerpt is plain text. Never render links or terminal escape
//! sequences, or put history from a worker in the primary transcript.
use super::{status, Line, Row, Style, Theme};
use crate::tui::{
    markdown::{wrap_ranges, WrapMode},
    state::workers::History,
};
use ratatui::text::Span;

const PREFIX: usize = 10;
pub(super) fn rows(view: &History, width: usize) -> Vec<(&'static str, &str)> {
    let mut rows = Vec::new();
    let columns = width.saturating_sub(PREFIX);
    for (role, text) in &view.lines {
        let mut label = *role;
        for line in text.split('\n') {
            for range in wrap_ranges(line, columns, WrapMode::Word) {
                rows.push((label, &line[range]));
                label = "";
            }
        }
    }
    if rows.is_empty() {
        rows.push(("", "No visible saved messages."));
    }
    rows
}

pub(super) fn lines(
    view: &History,
    row: &Row,
    page: usize,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let rows = rows(view, width);
    let start = rows
        .len()
        .saturating_sub(page)
        .saturating_sub(view.from_bottom);
    let end = (start + page).min(rows.len());
    let label = Style::new().fg(theme.accent_soft);
    let scope = if view.limited {
        "recent only"
    } else {
        "saved text"
    };
    let mut lines = vec![
        Line::styled(format!("{}  {}", row.id, status(row)), label),
        Line::styled(
            format!("Rows {}–{} of {} · {scope}", start + 1, end, rows.len()),
            theme.muted_style(),
        ),
    ];
    for (role, text) in &rows[start..end] {
        let style = if matches!(*role, "Hidden" | "Action" | "Result") {
            theme.muted_style()
        } else {
            Style::new().fg(theme.text)
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{role:<8}│ "), label),
            Span::styled((*text).to_owned(), style),
        ]));
    }
    lines.push(Line::styled(
        "↑↓ PgUp/Dn Scroll    F5 Refresh    Tab/Esc  Back",
        theme.muted_style(),
    ));
    lines
}
