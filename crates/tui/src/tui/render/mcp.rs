//! Show only metadata from the trusted registration, never the launch command
//! or remote endpoint. A clipped review cannot arm the confirmation shortcut.
use super::{centered_rect, modal_block, truncate_display, Frame, Rect, Theme};
use crate::tui::mcp::{Diagnosis, Issue, Picker, Row, QUESTION};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph},
};

pub(super) enum Search<'a> {
    Servers(&'a str),
    Prompts(&'a str),
}

/// Keep a reserved row for the query on narrow screens and for navigation
/// hints when it fits in the heading. Do not move the selected row on edit.
pub(super) fn search(
    title: String,
    field: Search<'_>,
    matches: usize,
    width: usize,
    theme: &Theme,
) -> (Block<'static>, Line<'static>) {
    let (query, label, placeholder) = match field {
        Search::Servers(query) => (query, "Filter · ", "▌Search MCP servers"),
        Search::Prompts(query) => (query, "Filter › ", "▌Search MCP prompts"),
    };
    let prefix = format!("◆ {title}   ");
    let lead = Span::raw(&prefix).width();
    let inline = lead + Span::raw(placeholder).width() <= width;
    let room = if inline { width - lead } else { width };
    let filter = if query.is_empty() {
        truncate_display(placeholder, room)
    } else if room == 0 {
        String::new()
    } else {
        let label = if room >= Span::raw(label).width() + 5 {
            label
        } else {
            ""
        };
        let tail = super::palette::near_caret(query, room - Span::raw(label).width() - 1, true);
        format!("{label}{tail}▌")
    };
    let style = Style::new().fg(theme.accent_soft);
    if !inline {
        return (
            modal_block(title, theme.accent, theme),
            Line::styled(filter, style),
        );
    }
    let block = super::modal_frame(theme.accent, theme).title(Line::from(vec![
        Span::styled(
            prefix,
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled(filter, style),
    ]));
    let mut hints = Vec::new();
    if matches > 1 {
        hints.push("Home / End First / last");
    }
    if !query.is_empty() {
        hints.push("Ctrl+U Clear filter");
    }
    hints.push("Esc Back");
    let hint = truncate_display(&hints.join(" · "), width);
    (block, Line::styled(hint, theme.muted_style()))
}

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

fn fits(area: Rect, menu: &Picker) -> bool {
    !menu.status_only()
        && !menu.working
        && area.height >= 9
        && menu.selection().is_some_and(|row| {
            review(row).iter().all(|line| {
                Line::raw(line.as_str()).width() <= usize::from(area.width.saturating_sub(4))
            })
        })
}

fn issue_layout(area: Rect, issue: Issue, style: Style) -> (Rect, Vec<Line<'static>>, usize) {
    let rect = centered_rect(
        area,
        82.min(area.width.saturating_sub(2)),
        19.min(area.height.saturating_sub(2)),
    );
    let w = rect.width.saturating_sub(2);
    if w < 30 || rect.height < 7 {
        return (rect, vec![], 0);
    }
    let text = format!(
        "Copy summary\n{}\n\nNext checks\n{}\n\nDraft question + summary\n{QUESTION}",
        issue.summary(),
        issue.steps()
    );
    let lines = crate::tui::markdown::render_text_block(&text, usize::from(w), style, &[]);
    (rect, lines, usize::from(rect.height - 4))
}

fn list_width(menu: &Picker) -> u16 {
    let needed = menu
        .selection()
        .filter(|row| row.issue.is_some())
        .map(|row| Line::raw(format!("› {} · {}", row.label(), row.transport)).width() + 2)
        .unwrap_or_default();
    u16::try_from(needed).unwrap_or(u16::MAX).max(82)
}

pub(super) fn prepare(area: Rect, menu: &mut Picker, idle: bool) {
    menu.painted = None;
    if menu.status_only() {
        return;
    }
    if menu.ticket.is_some() {
        menu.disarm_help();
        if idle && !menu.paste_blocked && fits(area, menu) {
            menu.mark_review(area.as_size());
        }
        return;
    }
    let Some(index) = menu.index() else {
        menu.disarm_help();
        return;
    };
    let Some(row) = menu
        .rows
        .get(index)
        .filter(|_| idle && !menu.working && !menu.filter_rejected && !menu.paste_blocked)
    else {
        menu.disarm_help();
        return;
    };
    if let Some(view) = &mut menu.diagnosis {
        if view.row != index || Some(view.issue) != row.issue {
            menu.diagnosis = None;
            menu.pending = None;
            return;
        }
        let (rect, lines, cap) = issue_layout(area, view.issue, Style::new());
        if cap == 0 {
            menu.disarm_help();
            return;
        }
        let size = Some((rect.width, rect.height));
        if view.size != size {
            menu.pending = None;
            *view = Diagnosis::new(index, view.issue);
            view.size = size;
        }
        view.pages = lines.len().div_ceil(cap);
        view.visible = view.page < view.pages;
        if view.visible && view.page <= view.seen {
            view.seen = view.seen.max(view.page + 1);
        }
        return;
    }
    let width = usize::from(
        list_width(menu)
            .min(area.width.saturating_sub(2))
            .saturating_sub(2),
    );
    if area.height >= 7
        && Line::raw(format!("› {} · {}", row.label(), row.transport)).width() <= width
        && Line::raw(&row.status).width() + 2 <= width
    {
        menu.painted = Some(index);
    }
}

fn draw_issue(frame: &mut Frame, area: Rect, view: &Diagnosis, theme: &Theme, draft: bool) {
    let (rect, lines, cap) = issue_layout(area, view.issue, Style::new().fg(theme.text));
    let block = modal_block("MCP troubleshooting".to_owned(), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if cap == 0 {
        frame.render_widget(Paragraph::new("Enlarge to review · Esc back"), inner);
        return;
    }
    let pages = lines.len().div_ceil(cap);
    let mut page: Vec<_> = lines.into_iter().skip(view.page * cap).take(cap).collect();
    page.resize_with(cap, Line::default);
    let notice = view.notice.unwrap_or(if view.ready() {
        "Reviewed"
    } else {
        "↑↓ review"
    });
    page.push(Line::styled(
        format!("{}/{} · {notice}", view.page + 1, pages),
        if view.notice.is_some() {
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
        } else {
            theme.muted_style()
        },
    ));
    page.push(Line::styled(
        if view.ready() && draft {
            "C copy · I draft · Esc back"
        } else if view.ready() {
            "C copy · Esc back"
        } else {
            "PgUp/Dn pages · Esc back"
        },
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
    ));
    frame.render_widget(Paragraph::new(page), inner);
}

pub(super) fn draw(frame: &mut Frame, area: Rect, menu: &Picker, theme: &Theme, draft: bool) {
    if let Some(view) = &menu.diagnosis {
        return draw_issue(frame, area, view, theme, draft);
    }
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
        list_width(menu)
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
    } else if menu.status_only() {
        format!(
            "MCP status · Read-only · {} of {}",
            menu.matches.len(),
            menu.rows.len()
        )
    } else {
        format!(
            "MCP servers · {} of {}",
            menu.matches.len(),
            menu.rows.len()
        )
    };
    let (block, search_row) = if review_open || menu.filter_rejected || menu.paste_blocked {
        (modal_block(heading, theme.accent, theme), Line::default())
    } else {
        search(
            heading,
            Search::Servers(&menu.query),
            menu.matches.len(),
            usize::from(rect.width.saturating_sub(2)),
            theme,
        )
    };
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let accent = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    if menu.filter_rejected || menu.paste_blocked {
        let (message, key) = if menu.filter_rejected {
            ("Filter rejected", "Ctrl+U clear filter")
        } else {
            ("Paste ignored", "Esc cancel and review again")
        };
        let mut lines = vec![Line::styled(message, Style::new().fg(theme.warning))];
        if Line::raw(key).width() <= usize::from(inner.width) {
            lines.push(Line::styled(key, accent));
        }
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }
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
            } else if menu.visible && fits(area, menu) {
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
                    Line::styled(
                        if fits(area, menu) {
                            "Focus to review"
                        } else {
                            "Enlarge to review"
                        },
                        accent,
                    ),
                    Line::raw("Esc cancel"),
                ]
            };
            frame.render_widget(Paragraph::new(lines), inner);
        }
        return;
    }
    let w = usize::from(inner.width);
    let mut lines = vec![search_row];
    if menu.rows.is_empty() {
        lines.push(Line::raw("No global MCP servers configured."));
        if !menu.status_only() {
            lines.push(Line::raw("Add a server in Settings, then /reload."));
        }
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
            let style = if menu.status_only() && row.issue.is_some() {
                Style::new().fg(theme.warning)
            } else if row.connected {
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
            if menu.status_only() {
                "Live status · /mcps manages global servers from an idle chat"
            } else if menu.can_diagnose() {
                "Ctrl+D Troubleshoot · changes last until reload or workspace switch"
            } else if menu.selection().is_some_and(|row| row.issue.is_some()) {
                "Enlarge to review server details"
            } else {
                "Global settings · changes last until reload or workspace switch"
            },
            theme.muted_style(),
        ));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}
