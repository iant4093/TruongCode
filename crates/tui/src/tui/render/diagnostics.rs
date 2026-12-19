//! Live diagnostics are a local view. Copy only display-safe text into cells.
use super::{
    centered_rect, render_text_block, tail_display, truncate_display, visible_window, Clear, Color,
    Frame, Line, Modifier, Paragraph, Rect, Span, Style, Text, Theme,
};
use crate::tui::diagnostics::{label, DiagnosticsMenu, Problems};
use opencode_core::DiagnosticSeverity;

fn color(severity: DiagnosticSeverity, theme: &Theme) -> Color {
    match severity {
        DiagnosticSeverity::Error => theme.error,
        DiagnosticSeverity::Warning => theme.warning,
        DiagnosticSeverity::Information => theme.secondary,
        DiagnosticSeverity::Hint => theme.muted,
    }
}

pub(super) fn layout(area: Rect, expanded: bool) -> (Rect, usize) {
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(102),
        area.height.saturating_sub(2).min(24),
    );
    let reserved = if expanded { 2 } else { 7 };
    (
        rect,
        usize::from(rect.height.saturating_sub(reserved)).max(1),
    )
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    menu: &DiagnosticsMenu,
    reports: &Problems,
    theme: &Theme,
) {
    let (rect, page) = layout(area, menu.expanded);
    let severity = menu.severity.map_or("All", label);
    let count = menu.matches.len();
    let limit = if reports.limited() { " · limited" } else { "" };
    let block = super::modal_block(
        format!("Diagnostics · {severity} · {count}{limit}"),
        theme.accent,
        theme,
    );
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let width = usize::from(inner.width);
    if width < 6 || inner.height == 0 {
        return;
    }
    if menu.expanded {
        if let Some((path, issue)) = menu.current(reports) {
            let lines = render_text_block(
                &issue.full_text(path),
                width,
                Style::new().fg(theme.text),
                &[],
            );
            let offset = menu.offset.min(lines.len().saturating_sub(page));
            frame.render_widget(
                Paragraph::new(Text::from(
                    lines
                        .into_iter()
                        .skip(offset)
                        .take(page)
                        .collect::<Vec<_>>(),
                )),
                inner,
            );
        }
        return;
    }
    let query = if menu.query.is_empty() {
        "Search files, messages or codes".to_owned()
    } else {
        tail_display(&menu.query, width.saturating_sub(3))
    };
    let mut lines = vec![if menu.invalid_query {
        Line::styled(
            "Use one line of up to 128 characters.",
            Style::new().fg(theme.warning),
        )
    } else {
        Line::styled(format!("› {query}▌"), Style::new().fg(theme.accent))
    }];
    if count == 0 {
        let text = if reports.limited() && menu.query.is_empty() && menu.severity.is_none() {
            "No recent diagnostics."
        } else if menu.query.is_empty() && menu.severity.is_none() {
            "No diagnostics in this chat."
        } else {
            "No matching diagnostics."
        };
        lines.push(Line::styled(text, theme.muted_style()));
        if menu.query.is_empty() && menu.severity.is_none() {
            lines.push(Line::styled(
                "Language servers report issues after file reads and edits.",
                theme.muted_style(),
            ));
        }
    }
    let start = visible_window(menu.selected, count, page);
    for (index, &key) in menu.matches.iter().enumerate().skip(start).take(page) {
        let Some((path, issue)) = reports.get(key) else {
            continue;
        };
        let active = index == menu.selected;
        let marker = if active { "›" } else { " " };
        let location = tail_display(&issue.location(path), (width / 2).max(8));
        let prefix = format!("{marker} {:<7} ", label(issue.severity));
        let mut row = Line::from(vec![
            Span::styled(prefix, Style::new().fg(color(issue.severity, theme))),
            Span::styled(location, Style::new().fg(theme.text)),
        ]);
        row.spans.push(Span::styled(
            truncate_display(
                &format!("  {}", issue.message),
                width.saturating_sub(row.width()),
            ),
            Style::new().fg(theme.muted),
        ));
        if active {
            row.spans
                .push(Span::raw(" ".repeat(width.saturating_sub(row.width()))));
            row.style = Style::new()
                .bg(theme.selection_bg)
                .add_modifier(Modifier::BOLD);
        }
        lines.push(row);
    }
    if let Some((path, issue)) = menu.current(reports) {
        lines.push(Line::styled(
            tail_display(&issue.location(path), width),
            Style::new().fg(theme.accent_soft),
        ));
        lines.push(Line::styled(
            truncate_display(&issue.heading(), width),
            Style::new().fg(color(issue.severity, theme)),
        ));
        lines.extend(
            render_text_block(&issue.message, width, Style::new().fg(theme.text), &[])
                .into_iter()
                .take(2),
        );
    }
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
}
