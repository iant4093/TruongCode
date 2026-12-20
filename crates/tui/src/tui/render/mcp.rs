//! Show only metadata from the trusted registration, never the launch command
//! or remote endpoint. A clipped review cannot arm the confirmation shortcut.
use super::{centered_rect, modal_block, truncate_display, Frame, Rect, Theme};
use crate::tui::mcp::{Picker, Row};
use ratatui::{
    style::{Modifier, Style},
    text::Line,
    widgets::{Clear, Paragraph},
};

fn review(row: &Row) -> Vec<String> {
    vec![
        format!("{} · {}", row.action(), row.label()),
        if row.connected {
            "Tools and resources will leave this workspace."
        } else if row.transport == "stdio" {
            "Runs the process from your global settings."
        } else {
            "Contacts the server from your global settings."
        }
        .to_owned(),
        if row.enabled {
            "Until reload. Your settings stay unchanged."
        } else {
            "Until reload. Disabled by default."
        }
        .to_owned(),
        String::new(),
        "Ctrl+Y Confirm    Esc Cancel".to_owned(),
    ]
}

pub(super) fn fits(area: Rect, menu: &Picker) -> bool {
    !menu.working
        && area.height >= 9
        && menu.selection().is_some_and(|row| {
            review(row).iter().all(|line| {
                Line::raw(line.as_str()).width() <= usize::from(area.width.saturating_sub(4))
            })
        })
}

pub(super) fn draw(frame: &mut Frame, area: Rect, menu: &Picker, theme: &Theme) {
    let review_open = menu.ticket.is_some();
    let width = if review_open {
        let max = menu
            .selection()
            .map(|row| Line::raw(review(row)[0].clone()).width())
            .unwrap_or_default();
        u16::try_from(max.saturating_add(2))
            .unwrap_or(u16::MAX)
            .max(54)
    } else {
        82
    };
    let height = if review_open {
        7
    } else {
        menu.matches.len().clamp(1, 8) as u16 * 2 + 5
    };
    let rect = centered_rect(
        area,
        width.min(area.width.saturating_sub(2)),
        height.min(area.height.saturating_sub(2)),
    );
    let heading = if review_open {
        "MCP connection".to_owned()
    } else {
        format!(
            "MCP servers · {} of {}",
            menu.matches.len(),
            menu.rows.len()
        )
    };
    let block = modal_block(heading, theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let accent = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    if review_open {
        if let Some(row) = menu.selection() {
            let lines = if menu.working {
                vec![
                    Line::styled(
                        if row.connected {
                            "Disconnecting…"
                        } else {
                            "Connecting…"
                        },
                        accent,
                    ),
                    Line::raw(row.label()),
                ]
            } else if fits(area, menu) {
                review(row)
                    .into_iter()
                    .enumerate()
                    .map(|(i, text)| {
                        Line::styled(
                            text,
                            if i == 0 || i == 4 {
                                accent
                            } else {
                                Style::new().fg(theme.text)
                            },
                        )
                    })
                    .collect()
            } else {
                vec![
                    Line::styled("Enlarge to review", accent),
                    Line::raw("Esc cancel"),
                ]
            };
            frame.render_widget(Paragraph::new(lines), inner);
        }
        return;
    }
    let w = usize::from(inner.width);
    let filter = if menu.query.is_empty() {
        "Type to filter".to_owned()
    } else {
        format!("Filter · {}", menu.query.escape_debug())
    };
    let mut lines = vec![Line::styled(
        truncate_display(&filter, w),
        theme.muted_style(),
    )];
    if menu.rows.is_empty() {
        lines.push(Line::raw("No global MCP servers configured."));
        lines.push(Line::raw("Add a server in Settings, then /reload."));
    } else if menu.matches.is_empty() {
        lines.push(Line::raw("No matching server."));
    } else {
        let cap = (usize::from(inner.height).saturating_sub(2) / 2).max(1);
        let start = menu
            .selected
            .saturating_sub(cap / 2)
            .min(menu.matches.len().saturating_sub(cap));
        for (offset, &index) in menu.matches.iter().skip(start).take(cap).enumerate() {
            let row = &menu.rows[index];
            let selected = start + offset == menu.selected;
            let prefix = if selected { "› " } else { "  " };
            let name = format!("{prefix}{} · {}", row.label(), row.transport);
            lines.push(Line::styled(
                truncate_display(&name, w),
                if selected {
                    accent
                } else {
                    Style::new().fg(theme.text)
                },
            ));
            let style = if row.connected {
                Style::new().fg(theme.success)
            } else {
                theme.muted_style()
            };
            lines.push(Line::styled(
                truncate_display(&format!("  {}", row.status), w),
                style,
            ));
        }
        lines.push(Line::styled(
            "Global settings · changes last until reload or workspace switch",
            theme.muted_style(),
        ));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}
