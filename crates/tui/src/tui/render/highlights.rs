use super::{centered_rect, modal_block, Clear, Frame, Line, Paragraph, Rect, Span, Style, Theme};
use crate::tui::{
    highlights::View,
    markdown::{sanitize, truncate_display},
};

fn panel(area: Rect) -> Rect {
    centered_rect(
        area,
        area.width.saturating_sub(2).min(80),
        area.height.saturating_sub(2).min(24),
    )
}

pub(super) fn layout(view: &mut View, area: Rect) {
    let rect = panel(area);
    if rect.height >= 5 && rect.width >= 16 {
        view.layout(usize::from(rect.width - 4), usize::from(rect.height - 3));
    }
}

pub(super) fn draw(frame: &mut Frame, area: Rect, view: &View, theme: &Theme) {
    let rect = panel(area);
    frame.render_widget(Clear, rect);
    let title = format!("What's new · {}", sanitize(crate::cli::CLI_VERSION));
    let block = modal_block(title, theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if rect.height < 5 || rect.width < 16 {
        frame.render_widget(Paragraph::new("Resize · Esc"), inner);
        return;
    }
    let mut fallback;
    let view = if view.lines().next().is_none() {
        fallback = view.clone();
        layout(&mut fallback, area);
        &fallback
    } else {
        view
    };
    let body = inner.height - 1;
    for (index, (first, text)) in view.lines().take(usize::from(body)).enumerate() {
        let prefix = if first { "• " } else { "  " };
        let row = Line::from(vec![
            Span::styled(prefix, Style::new().fg(theme.accent)),
            Span::styled(text, Style::new().fg(theme.text)),
        ]);
        frame.render_widget(
            row,
            Rect::new(inner.x, inner.y + index as u16, inner.width, 1),
        );
    }
    let help = if let Some((last, count)) = view.position() {
        format!("Esc close · {last}/{count} · ↑↓ scroll · PgUp/PgDn")
    } else {
        "Esc close".to_owned()
    };
    frame.render_widget(
        Line::styled(
            truncate_display(&help, inner.width.into()),
            theme.muted_style(),
        ),
        Rect::new(inner.x, inner.y + body, inner.width, 1),
    );
}
