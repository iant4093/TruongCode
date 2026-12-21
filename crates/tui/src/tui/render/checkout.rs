//! The confirmation requires every path, the branch, source commit and
//! action to fit on one screen. Reuse the move dialog's lossless path wrap.
use super::{
    centered_rect, modal_block, move_session::path_rows, render_text_block, Clear, Frame, Line,
    Paragraph, Rect, Style, Theme,
};
use crate::tui::checkout::{Form, Review};

fn bounds(area: Rect) -> Rect {
    centered_rect(
        area,
        area.width.saturating_sub(2).min(120),
        area.height.saturating_sub(2),
    )
}

fn review_lines(area: Rect, review: &Review, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let width = usize::from(area.width.saturating_sub(2));
    if width < 38 {
        return None;
    }
    let body = Style::new().fg(theme.text);
    let accent = Style::new().fg(theme.accent);
    let mut rows = path_rows("From", &review.source.workspace_path, width, body);
    rows.extend(path_rows(
        "Source",
        &review.source_branch,
        width,
        theme.muted_style(),
    ));
    rows.extend(path_rows(
        "Commit",
        review.plan.head(),
        width,
        theme.muted_style(),
    ));
    rows.extend(path_rows("Branch", review.plan.branch(), width, accent));
    rows.extend(path_rows("To", review.plan.destination(), width, body));
    rows.push(Line::default());
    rows.extend(render_text_block(
        "Opens a new chat with committed files only. Your current chat and edits stay here. No startup script or hook runs.",
        width, body, &[],
    ));
    rows.push(Line::styled("Enter Create and open · Esc Cancel", accent));
    rows.push(Line::styled("Backspace Edit name", theme.muted_style()));
    (rows.len() <= usize::from(area.height.saturating_sub(2))
        && rows.iter().all(|line| line.width() <= width))
    .then_some(rows)
}

pub(super) fn fits(area: Rect, review: &Review) -> bool {
    review_lines(bounds(area), review, &Theme::default()).is_some()
}

pub(super) fn draw(frame: &mut Frame, area: Rect, form: &Form, theme: &Theme) {
    let outer = bounds(area);
    let width = usize::from(outer.width.saturating_sub(2)).max(1);
    let (title, content) = if let Some(review) = &form.review {
        (
            "Create and open worktree?",
            review_lines(outer, review, theme),
        )
    } else {
        let accent = Style::new().fg(theme.accent);
        let mut rows = render_text_block(&format!("Name  {}▌", form.name), width, accent, &[]);
        rows.extend(render_text_block(
            "Leave blank for a generated name. Use up to 64 letters, digits, dots, dashes or underscores.",
            width, theme.muted_style(), &[],
        ));
        if let Some(error) = form.error {
            rows.extend(render_text_block(
                error,
                width,
                Style::new().fg(theme.warning),
                &[],
            ));
        }
        rows.push(Line::styled(
            "Enter Review · Ctrl+U Clear · Esc Cancel",
            accent,
        ));
        let fits = rows.len() <= usize::from(outer.height.saturating_sub(2)) && width >= 40;
        ("New worktree", fits.then_some(rows))
    };
    let rows = content.unwrap_or_else(|| {
        vec![
            Line::styled("Enlarge to review", Style::new().fg(theme.warning)),
            Line::raw("Esc Cancel"),
        ]
    });
    let rect = centered_rect(outer, outer.width, rows.len() as u16 + 2);
    let block = modal_block(title.to_owned(), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(rows), inner);
}
