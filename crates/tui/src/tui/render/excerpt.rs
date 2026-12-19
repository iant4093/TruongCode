use super::{
    centered_rect, modal_block, render_text_block, Clear, Frame, Line, Paragraph, Rect, Style,
    Text, Theme,
};
use crate::tui::excerpt::{Phase, Review};

fn layout(area: Rect, review: &Review) -> (Rect, Vec<Line<'static>>, usize) {
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(102),
        area.height.saturating_sub(2).min(24),
    );
    let width = usize::from(rect.width.saturating_sub(2));
    if width < 36 {
        return (rect, Vec::new(), 0);
    }
    let path = render_text_block(&review.ticket.label(), width, Style::new(), &[]);
    let page = usize::from(rect.height.saturating_sub(5)).saturating_sub(path.len());
    (rect, path, page)
}

pub(super) fn prepare(area: Rect, review: &mut Review, unobscured: bool) {
    let (rect, _, page) = layout(area, review);
    review.visible = unobscured && page >= 3;
    review.armed = None;
    review.page = page;
    if let Phase::Preview(snippet) = &review.phase {
        if review.visible {
            let width = usize::from(rect.width.saturating_sub(2));
            review.total = render_text_block(&snippet.content, width, Style::new(), &[]).len();
            review.offset = review.offset.min(review.total.saturating_sub(page));
        }
    }
}

pub(super) fn draw(frame: &mut Frame, area: Rect, review: &Review, theme: &Theme) {
    let (rect, path, page) = layout(area, review);
    let title = match review.phase {
        Phase::Confirm => "Read file lines?",
        Phase::Reading => "Checking file access",
        Phase::Preview(_) => "Preview selected lines",
        Phase::Failed(_) => "No text added",
    };
    let block = modal_block(title.to_owned(), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if page < 3 {
        frame.render_widget(
            Paragraph::new("Enlarge this window to review the full file path. Esc to cancel.")
                .wrap(ratatui::widgets::Wrap { trim: true }),
            inner,
        );
        return;
    }
    let mut lines = path
        .into_iter()
        .map(|line| line.style(Style::new().fg(theme.accent_soft)))
        .collect::<Vec<_>>();
    lines.push(Line::default());
    let width = usize::from(inner.width);
    let normal = Style::new().fg(theme.text);
    match &review.phase {
        Phase::Confirm => {
            lines.extend(render_text_block("Read the selected lines for a local preview. Nothing is sent. Use Ctrl+Y on the preview to add the text to your draft.",width,normal,&[]));
        }
        Phase::Reading => {
            lines.push(Line::styled("Waiting for the file…", theme.muted_style()));
        }
        Phase::Failed(error) => {
            lines.extend(render_text_block(
                error,
                width,
                Style::new().fg(theme.warning),
                &[],
            ));
        }
        Phase::Preview(snippet) => {
            let body = render_text_block(&snippet.content, width, normal, &[]);
            let count = body.len();
            let start = review.offset.min(count.saturating_sub(page));
            lines.extend(body.into_iter().skip(start).take(page));
            let status = if count > page {
                format!(
                    "Rows {}–{} of {count} · insert all",
                    start + 1,
                    start + page
                )
            } else {
                "Insert as editable prompt text".to_owned()
            };
            lines.push(Line::default());
            lines.push(Line::styled(status, Style::new().fg(theme.secondary)));
        }
    }
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
}
