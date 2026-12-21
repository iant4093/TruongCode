//! Transient shell pane. Only sanitized plain spans reach the screen.
use super::{
    centered_rect, modal_block, truncate_display, Clear, Frame, Line, Modifier, Paragraph, Rect,
    Span, Style, Theme,
};
use crate::tui::{
    markdown::{wrap_line, WrapMode},
    state::jobs::Menu,
};

fn geometry(area: Rect) -> Option<Rect> {
    if area.width < 52 || area.height < 11 {
        return None;
    }
    Some(centered_rect(
        area,
        area.width.saturating_sub(4).min(104),
        area.height.saturating_sub(2).min(30),
    ))
}

fn output(menu: &Menu, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(tail) = &menu.output {
        for line in tail.lines.iter() {
            lines.extend(wrap_line(
                Line::from(line.clone()),
                width,
                WrapMode::Word,
                &[],
            ));
        }
    }
    lines
}

pub(super) fn prepare(area: Rect, menu: &mut Menu, clear: bool) {
    menu.visible = false;
    let Some(rect) = geometry(area).filter(|_| clear) else {
        menu.disarm();
        return;
    };
    menu.visible = menu.pending.is_none();
    menu.page = usize::from(rect.height.saturating_sub(6)).max(1);
    if menu.output.is_some() {
        let all = output(menu, usize::from(rect.width.saturating_sub(2)));
        menu.limit = all.len().saturating_sub(menu.page);
        menu.offset = menu.offset.min(menu.limit);
    }
}

pub(super) fn draw(frame: &mut Frame, area: Rect, menu: &Menu, theme: &Theme) {
    let Some(rect) = geometry(area) else {
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new("Enlarge to 52×11 to review jobs. Esc closes.").style(theme.base()),
            area,
        );
        return;
    };
    frame.render_widget(Clear, rect);
    let block = modal_block(
        "Background jobs · current chat".to_owned(),
        theme.accent,
        theme,
    );
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let width = usize::from(inner.width);
    let page = usize::from(inner.height.saturating_sub(4)).max(1);
    let heading = Style::new()
        .fg(theme.accent_soft)
        .add_modifier(Modifier::BOLD);
    let danger = Style::new().fg(theme.warning).add_modifier(Modifier::BOLD);
    let mut lines = Vec::new();
    if let Some(target) = &menu.confirm {
        lines.push(Line::styled(format!("Stop {}?", target.id), danger));
        lines.push(Line::from("This asks the running process group to stop."));
        lines.push(Line::from("Unfinished work may be lost."));
        lines.push(Line::from(""));
        lines.push(Line::styled("Ctrl+Y  Stop this shell    Esc  Back", danger));
    } else if menu.pending.is_some() {
        lines.push(Line::styled("Checking shell permissions…", heading));
        lines.push(Line::from("Esc  Cancel"));
    } else if let (Some(tail), Some(row)) = (&menu.output, menu.row()) {
        lines.push(Line::styled(
            format!("{} · {} · output snapshot", row.key.id, row.label()),
            heading,
        ));
        lines.push(Line::styled(
            if tail.clipped {
                "Filtered or partial output"
            } else {
                "Recent output"
            },
            theme.muted_style(),
        ));
        let body = output(menu, width);
        lines.extend(body.into_iter().skip(menu.offset).take(page));
        lines.push(Line::styled(
            "↑↓  Scroll    F5  Refresh    Esc  Back",
            heading,
        ));
    } else {
        lines.push(Line::styled("Shell ID       State       Elapsed", heading));
        let top = menu.selected.saturating_sub(page - 1);
        for (i, row) in menu.rows.iter().enumerate().skip(top).take(page) {
            let (prefix, style) = if menu.selected == i {
                (
                    "›",
                    Style::new()
                        .fg(theme.text)
                        .bg(theme.selection_bg)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                (" ", theme.base())
            };
            let text = format!(
                "{prefix} {:<12} {:<11} {}s",
                row.key.id,
                row.label(),
                row.elapsed_ms / 1000
            );
            lines.push(Line::from(Span::styled(
                truncate_display(&text, width),
                style,
            )));
        }
        if menu.rows.is_empty() && menu.notice.is_none() {
            lines.push(Line::from("No active or unreported background shells."));
        }
        if let Some(notice) = menu.notice {
            lines.push(Line::styled(truncate_display(notice, width), danger));
        }
        lines.push(Line::styled(
            "Enter  Output    F5  Refresh    Esc  Close",
            heading,
        ));
        if menu.row().is_some_and(|r| r.can_stop()) {
            lines.push(Line::styled("Ctrl+D  Review stop", theme.muted_style()));
        }
    }
    frame.render_widget(Paragraph::new(lines).style(theme.base()), inner);
}
