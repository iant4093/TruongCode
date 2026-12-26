//! Transient shell pane. Only sanitized plain spans reach the screen.
use super::{
    centered_rect, modal_block, truncate_display, Clear, Frame, Line, Modifier, Paragraph, Rect,
    Span, Style, Theme,
};
use crate::tui::{
    markdown::{wrap_line, WrapMode},
    state::jobs::{Menu, Page, Tail},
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

fn output(tail: &Tail, width: usize) -> Vec<Line<'static>> {
    tail.lines
        .iter()
        .flat_map(|line| wrap_line(Line::from(line.clone()), width, WrapMode::Word, &[]))
        .collect()
}

fn has_text(line: &Line<'_>) -> bool {
    line.spans
        .iter()
        .any(|span| !span.content.trim().is_empty())
        && line.to_string() != "[line hidden]"
}

/// Reconstruct the exact displayed rows. A wrapped line cut off above or
/// below the viewport must never bring unseen text to the clipboard.
pub(in crate::tui) fn copy_page(page: &Page) -> Option<zeroize::Zeroizing<String>> {
    let lines = output(&page.snapshot, page.width);
    let mut text = zeroize::Zeroizing::new(String::new());
    let mut visible = false;
    for (i, line) in lines.iter().skip(page.offset).take(page.rows).enumerate() {
        if i != 0 {
            text.push('\n');
        }
        visible |= has_text(line);
        for span in &line.spans {
            text.push_str(&span.content);
        }
    }
    visible.then_some(text)
}

pub(super) fn prepare(area: Rect, menu: &mut Menu, clear: bool) {
    menu.check_screen(area.as_size());
    menu.reviewed = None;
    let Some(rect) = geometry(area).filter(|_| clear && menu.focused) else {
        menu.disarm();
        return;
    };
    menu.screen = menu.pending.is_none().then_some(area.as_size());
    menu.page = usize::from(rect.height.saturating_sub(6)).max(1);
    if let Some(tail) = &menu.output {
        let width = usize::from(rect.width.saturating_sub(2));
        let all = output(tail, width);
        // Keep a reader at the end of the same reviewed output when a
        // resize wraps its final lines. Preserve an earlier scroll position.
        let at_end = menu.offset >= menu.limit;
        menu.limit = all.len().saturating_sub(menu.page);
        menu.offset = if at_end {
            menu.limit
        } else {
            menu.offset.min(menu.limit)
        };
        if menu.screen.is_some()
            && menu.follow.is_none()
            && menu.confirm.is_none()
            && tail.captured
            && all.iter().skip(menu.offset).take(menu.page).any(has_text)
        {
            menu.reviewed = menu.row().map(|row| Page {
                key: row.key.clone(),
                snapshot: tail.clone(),
                offset: menu.offset,
                rows: menu.page,
                width,
            });
        }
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
        let following = menu.follow.is_some();
        let heading_text = if following {
            "Following output"
        } else {
            "output snapshot"
        };
        lines.push(Line::styled(
            format!("{} · {} · {heading_text}", row.key.id, row.label()),
            heading,
        ));
        let summary = if tail.clipped {
            "Filtered or partial output"
        } else {
            "Recent output"
        };
        let controls = if following {
            "↑ pauses"
        } else if row.can_stop() && menu.focused {
            "Home · End follow"
        } else {
            "Home · End"
        };
        lines.push(Line::styled(
            format!("{summary} · {controls}"),
            theme.muted_style(),
        ));
        let body = output(tail, width);
        lines.extend(body.into_iter().skip(menu.offset).take(page));
        if let Some(notice) = menu.notice {
            lines.push(Line::styled(
                truncate_display(notice, width),
                theme.muted_style(),
            ));
        }
        lines.push(Line::styled(
            if following {
                "Home pause  ↑↓ Scroll  F5 Refresh  Esc Back"
            } else if menu.reviewed.is_some() {
                "↑↓ Scroll  o Copy page  F5 Refresh  Esc Back"
            } else {
                "↑↓  Scroll    F5  Refresh    Esc  Back"
            },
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
