//! Render only host-verified fields. Names and titles can contain a copy of
//! the original assignment. Never show either in the inventory or a warning.
use super::{
    centered_rect, modal_block, truncate_display, Clear, Frame, Line, Modifier, Paragraph, Rect,
    Style, Theme,
};
use crate::tui::state::workers::Menu;

fn rect(area: Rect) -> Option<Rect> {
    (area.width >= 64 && area.height >= 14).then(|| {
        centered_rect(
            area,
            area.width.saturating_sub(4).min(98),
            area.height.saturating_sub(2).min(28),
        )
    })
}

pub(super) fn prepare(area: Rect, menu: &mut Menu, clear: bool) {
    let Some(rect) = rect(area).filter(|_| clear) else {
        menu.disarm();
        return;
    };
    menu.page = usize::from(rect.height.saturating_sub(8)).max(1);
    menu.visible = menu.pending.is_none();
}

pub(super) fn draw(frame: &mut Frame, area: Rect, menu: &Menu, theme: &Theme) {
    let Some(rect) = rect(area) else {
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new("Enlarge to 64×14 to review workers. Esc closes.").style(theme.base()),
            area,
        );
        return;
    };
    frame.render_widget(Clear, rect);
    let block = modal_block("Workers · current chat".into(), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let width = usize::from(inner.width);
    let title = Style::new()
        .fg(theme.accent_soft)
        .add_modifier(Modifier::BOLD);
    let warn = Style::new().fg(theme.warning).add_modifier(Modifier::BOLD);
    let mut lines = Vec::new();
    if let Some(id) = menu.confirm {
        lines.push(Line::styled("Stop this background worker?", warn));
        lines.push(Line::from(id.to_string()));
        lines.push(Line::from(
            "Unfinished work may be lost. The parent continues.",
        ));
        lines.push(Line::from(""));
        lines.push(Line::styled("Ctrl+Y  Request stop    Esc  Back", warn));
    } else {
        let running = menu.rows.iter().filter(|row| row.active).count();
        let label = if menu.active { "Active" } else { "Inactive" };
        let other = if menu.active { "inactive" } else { "active" };
        let count = if menu.active {
            running
        } else {
            menu.rows.len() - running
        };
        let count_other = menu.rows.len() - count;
        lines.push(Line::styled(
            format!(
                "{label} ({count})    Ctrl+A  Show {other} ({count_other}){}",
                if menu.truncated { " · limited" } else { "" }
            ),
            title,
        ));
        lines.push(Line::styled(
            "  Worker    Parent    Mode      Status       Recorded",
            theme.muted_style(),
        ));
        let page = usize::from(inner.height.saturating_sub(6)).max(1);
        let start = menu.selected.saturating_sub(page - 1);
        for (i, row) in menu.filtered().enumerate().skip(start).take(page) {
            let (mark, style) = if i == menu.selected {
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
            let status = if row.requested {
                "requested"
            } else if row.active {
                "running"
            } else {
                "inactive"
            };
            let parent = row
                .parent
                .map_or_else(|| "here".to_string(), |p| p.to_string()[..8].into());
            let line = format!(
                "{mark} {}  {parent:<8}  {:<8}  {status:<11}  {}",
                &row.id.to_string()[..8],
                row.mode.as_str(),
                row.cost.as_deref().unwrap_or("—")
            );
            lines.push(Line::styled(truncate_display(&line, width), style));
        }
        if let Some(row) = menu.row() {
            lines.push(Line::from(format!("Selected  {}", row.id)));
            if row.cancel {
                lines.push(Line::styled(
                    "Ctrl+D  Review stop for this background worker",
                    title,
                ));
            } else if !row.active {
                lines.push(Line::styled(
                    "Enter  Open read-only after the turn finishes",
                    title,
                ));
            }
        } else if menu.notice.is_none() {
            lines.push(Line::from(format!(
                "No {} workers in this chat.",
                label.to_lowercase()
            )));
        }
        if let Some(notice) = menu.notice {
            lines.push(Line::styled(truncate_display(notice, width), warn));
        }
        lines.push(Line::styled(
            "Snapshot · ↑↓  Select    F5  Refresh    Esc  Close",
            theme.muted_style(),
        ));
    }
    frame.render_widget(Paragraph::new(lines).style(theme.base()), inner);
}
