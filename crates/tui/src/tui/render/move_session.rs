//! Share the exact review layout between drawing and the confirmation gate.
use super::{centered_rect, modal_block, truncate_display, Frame, Rect, Theme};
use crate::tui::{tabs::title_text, workspace::MoveReview};
use ratatui::{
    style::Style,
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};

fn bounds(area: Rect) -> Rect {
    centered_rect(
        area,
        area.width.saturating_sub(2).min(128),
        area.height.saturating_sub(2),
    )
}

// Preserve every space in a path even at a wrapping boundary. Word wrapping
// trims them, which can make two different destinations look identical.
pub(super) fn path_rows(label: &str, name: &str, width: usize, style: Style) -> Vec<Line<'static>> {
    let text = Line::raw(format!("{label}  \"{}\"", name.escape_debug()));
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut used = 0;
    for unit in text.styled_graphemes(style) {
        let cells = Span::raw(unit.symbol).width();
        if used + cells > width && !current.is_empty() {
            lines.push(Line::styled(std::mem::take(&mut current), style));
            used = 0;
        }
        current.push_str(unit.symbol);
        used += cells;
    }
    lines.push(Line::styled(current, style));
    lines
}

fn content(bounds: Rect, review: &MoveReview, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let width = usize::from(bounds.width.saturating_sub(2));
    if width < 30 {
        return None;
    }
    let chat = review.family.root();
    let title = title_text(&chat.title);
    let workers = review.family.sessions().count().saturating_sub(1);
    let snapshots = review.family.snapshot_count();
    let mut lines = vec![
        Line::styled(
            truncate_display(&title.escape_debug().to_string(), width),
            Style::new().fg(theme.accent),
        ),
        Line::raw(format!("Workers moving with this chat · {workers}")),
        Line::raw(format!("Undo points to discard · {snapshots}")),
        Line::raw("Files stay in place. Destination settings apply."),
        Line::raw("Clears saved goals and working directories."),
        Line::raw("Clears effort overrides and worker names."),
    ];
    lines.extend(path_rows(
        "To  ",
        review.destination.path.to_str()?,
        width,
        Style::new().fg(theme.text),
    ));
    lines.extend(path_rows(
        "From",
        &chat.workspace_path,
        width,
        theme.muted_style(),
    ));
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        "Y Move chat   N / Esc Cancel",
        Style::new().fg(theme.accent),
    ));
    (lines.len() <= usize::from(bounds.height.saturating_sub(2))
        && lines.iter().all(|line| line.width() <= width))
    .then_some(lines)
}

pub(super) fn fits(area: Rect, review: &MoveReview) -> bool {
    content(bounds(area), review, &Theme::default()).is_some()
}

pub(super) fn draw(frame: &mut Frame, area: Rect, review: &MoveReview, theme: &Theme) {
    let outer = bounds(area);
    let lines = content(outer, review, theme).unwrap_or_else(|| {
        vec![
            Line::styled("Enlarge to review", Style::new().fg(theme.warning)),
            Line::raw("Esc cancel"),
        ]
    });
    let rect = centered_rect(outer, outer.width, lines.len() as u16 + 2);
    let block = modal_block("Move this chat?".to_owned(), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(lines), inner);
}
