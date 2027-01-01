//! Render only host-verified fields. Names and titles can contain a copy of
//! the original assignment. Never show either in the inventory or a warning.
use super::{
    centered_rect, modal_block, truncate_display, Clear, Frame, Line, Modifier, Paragraph, Rect,
    Style, Theme,
};
use crate::tui::{
    app::worker_pointer,
    state::{
        workers::{Details, Menu, Row},
        AppState,
    },
};

mod history;

const DETAIL_FIXED_LINES: u16 = 8;

fn status(row: &Row) -> &'static str {
    row.status()
}

fn detail_lines(
    menu: &Menu,
    details: &Details,
    row: &Row,
    title: Style,
    theme: &Theme,
    keys: &crate::tui::keymap::ActivityHints,
) -> Vec<Line<'static>> {
    let start = details.offset;
    let end = start.saturating_add(menu.page).min(details.parents.len());
    let stop = if row.cancel {
        keys.stop.as_ref().map_or_else(
            || "Stop shortcut disabled.".to_string(),
            |key| format!("{key}  Review stop for this background worker"),
        )
    } else if let Some(notice) = menu.notice {
        notice.to_owned()
    } else if row.unknown {
        "Nested activity unavailable. Stop unavailable.".to_owned()
    } else {
        "Stop unavailable for this worker.".to_owned()
    };
    let mut lines = vec![
        Line::styled(format!("Worker    {}", row.id), title),
        Line::from(format!(
            "Mode      {}    Status  {}",
            row.mode.as_str(),
            status(row)
        )),
        Line::from(format!(
            "Started   {}",
            crate::cli::format_utc_millis(row.created_at)
        )),
        Line::from(match &row.cost {
            Some(cost) => format!("Recorded  {cost} (may include estimates)"),
            None => "Recorded  Cost unavailable".into(),
        }),
        Line::styled(
            stop,
            if row.cancel {
                title
            } else {
                theme.muted_style()
            },
        ),
        Line::from(format!(
            "Direct {}  Descendants {}  Running {}  Unknown {}",
            details.children, details.descendants, details.running, details.unknown,
        )),
        Line::styled(
            format!(
                "Parent chain  {}–{} of {} · nearest first",
                start + 1,
                end,
                details.parents.len()
            ),
            title,
        ),
    ];
    for (index, id) in details.parents.iter().enumerate().take(end).skip(start) {
        let label = if index == 0 {
            "Parent"
        } else if *id == menu.session {
            "Chat"
        } else {
            "Ancestor"
        };
        lines.push(Line::from(format!("{label:<10}{id}")));
    }
    lines.push(Line::styled(
        "↑↓ Parents   T Transcript   F5 Refresh   Tab/Esc  Back",
        theme.muted_style(),
    ));
    lines
}

pub(super) fn rect(area: Rect) -> Option<Rect> {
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
    if let Some(details) = &mut menu.details {
        if let Some(view) = &mut details.history {
            let width = usize::from(rect.width.saturating_sub(2));
            menu.page = usize::from(rect.height.saturating_sub(5)).max(1);
            view.max = history::rows(view, width).len().saturating_sub(menu.page);
            view.from_bottom = view.from_bottom.min(view.max);
            menu.visible = menu.pending.is_none();
            return;
        }
        menu.page = usize::from(rect.height.saturating_sub(2 + DETAIL_FIXED_LINES)).max(1);
        details.offset = details
            .offset
            .min(details.parents.len().saturating_sub(menu.page));
    } else {
        menu.page = list_page(rect, menu);
    }
    menu.visible = menu.pending.is_none();
    menu.filter_painted();
}

fn list_page(rect: Rect, menu: &Menu) -> usize {
    let extra = u16::from(menu.filter_text().is_some());
    usize::from(rect.height.saturating_sub(8 + extra)).max(1)
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    menu: &Menu,
    theme: &Theme,
    keys: &crate::tui::keymap::ActivityHints,
) -> Option<Box<worker_pointer::Frame>> {
    let Some(rect) = rect(area) else {
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new("Enlarge to 64×14 to review workers. Esc closes.").style(theme.base()),
            area,
        );
        return None;
    };
    let mut pointer = worker_pointer::Frame::new(state, menu, frame.area().as_size(), rect);
    frame.render_widget(Clear, rect);
    let heading =
        if menu.details.as_ref().is_some_and(|d| d.history.is_some()) && menu.confirm.is_none() {
            "Worker transcript · saved only"
        } else if menu.details.is_some() && menu.confirm.is_none() {
            if menu.truncated {
                "Worker details · read-only · counts limited"
            } else {
                "Worker details · read-only"
            }
        } else {
            "Workers · current chat"
        };
    let mut heading = heading.to_owned();
    if menu.details.is_none() && menu.confirm.is_none() && menu.filter_text().is_none() {
        let hidden = menu.folded_count();
        let summary = if hidden > 0 {
            format!(" · {hidden} hidden")
        } else {
            String::new()
        };
        heading.push_str(&summary);
        if let Some((folded, count)) = menu.row().and_then(|row| menu.branch(row.id)) {
            let action = if folded { "Expand" } else { "Fold" };
            let cue = format!(" · Space {action} {count}");
            // Leave the icon, left border and one separator clear of
            // the activity tabs drawn after this popup.
            let room = usize::from(rect.width.saturating_sub(super::ACTIVITY_TAB_COLUMNS + 4));
            let fits = |text: &str| super::Span::raw(text).width() <= room;
            let mut label = format!("{heading}{cue}");
            if !fits(&label) {
                label = format!("Workers{summary}{cue}");
            }
            if fits(&label) {
                heading = label;
                if let Some(targets) = pointer.as_deref_mut() {
                    targets.branch = Some((folded, count));
                }
            }
        }
    }
    let block = modal_block(heading, theme.accent, theme);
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
        // The stop targets one direct worker. Its own helpers share its
        // cancellation, even when this inventory cannot show them all.
        if menu
            .row()
            .is_some_and(|row| row.id == id && row.mode == opencode_core::AgentMode::Build)
        {
            lines.push(Line::styled(
                "Any helpers this worker runs also stop, even if folded.",
                warn,
            ));
        }
        lines.push(Line::from(""));
        lines.push(Line::styled("Ctrl+Y  Request stop    Esc  Back", warn));
    } else if let Some(details) = &menu.details {
        if let Some(row) = menu.row().filter(|row| row.id == details.id) {
            lines = if let Some(view) = &details.history {
                history::lines(view, row, menu.page, width, theme)
            } else {
                detail_lines(menu, details, row, title, theme, keys)
            };
        }
    } else {
        let running = menu.rows.iter().filter(|row| row.active).count();
        let (recorded, other_recorded) = if menu.has_unknown() {
            ("Recorded", "recorded")
        } else {
            ("Inactive", "inactive")
        };
        let label = if menu.active { "Active" } else { recorded };
        let other = if menu.active {
            other_recorded
        } else {
            "active"
        };
        let count = if menu.active {
            running
        } else {
            menu.rows.len() - running
        };
        let count_other = menu.rows.len() - count;
        let limit = if menu.truncated { " · limited" } else { "" };
        let filter = menu.filter_text();
        let counts = if filter.is_some() {
            format!("{} of {count}", menu.filtered().count())
        } else {
            count.to_string()
        };
        let heading = if menu.filtering() {
            format!("{label} ({counts}){limit}")
        } else {
            let switch = keys.switch_workers.as_deref().unwrap_or("Ctrl+A");
            format!("{label} ({counts})    {switch}  Show {other} ({count_other}){limit}")
        };
        lines.push(Line::styled(heading, title));
        if let Some(text) = filter {
            lines.push(if menu.invalid_filter() {
                Line::styled("Filter rejected · Backspace to reset", warn)
            } else if text.is_empty() {
                Line::styled("Filter    ▏ID, parent, mode or status", theme.muted_style())
            } else {
                let caret = if menu.filtering() { "▏" } else { "" };
                Line::styled(format!("Filter    {text}{caret}"), title)
            });
        }
        lines.push(Line::styled(
            "  Worker    Parent    Mode      Status       Recorded",
            theme.muted_style(),
        ));
        let page = list_page(rect, menu);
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
            let status = status(row);
            let parent = row
                .parent
                .map_or_else(|| "here".to_string(), |p| p.to_string()[..8].into());
            let branch = match menu.branch(row.id) {
                Some((true, _)) => "▸",
                Some((false, _)) => "▾",
                None => " ",
            };
            let line = format!(
                "{mark}{branch}{}  {parent:<8}  {:<8}  {status:<11}  {}",
                &row.id.to_string()[..8],
                row.mode.as_str(),
                row.cost.as_deref().unwrap_or("—")
            );
            let cells = super::Span::raw(&line).width();
            if let Some(targets) = pointer.as_deref_mut().filter(|_| cells <= width) {
                targets.add(
                    Rect::new(inner.x, inner.y + lines.len() as u16, cells as u16, 1),
                    i,
                    row,
                );
            }
            lines.push(Line::styled(truncate_display(&line, width), style));
        }
        if let Some(row) = menu.row() {
            let identity = Line::from(format!("Selected  {}", row.id));
            if identity.width() <= width && lines.len() < usize::from(inner.height) {
                if let Some(targets) = pointer.as_deref_mut() {
                    targets.selected_id = Some(row.id);
                }
            }
            lines.push(identity);
            let mut hint = if menu.filtering() {
                "Type an ID, parent, mode or status".to_string()
            } else if row.cancel || row.active || row.unknown {
                keys.select.as_ref().map_or_else(
                    || "Tab  Details".into(),
                    |key| format!("{key}/Tab  Details"),
                )
            } else {
                keys.select.as_ref().map_or_else(
                    || "Tab  Details".into(),
                    |key| format!("Tab  Details    {key}  Open read-only when idle"),
                )
            };
            if row.cancel && !menu.filtering() {
                if let Some(stop) = &keys.stop {
                    hint.push_str(&format!("    {stop}  Review stop"));
                }
            }
            lines.push(Line::styled(hint, title));
        } else if filter.is_some() && !menu.invalid_filter() {
            lines.push(Line::from("No matching workers."));
        } else if menu.notice.is_none() && !menu.invalid_filter() {
            lines.push(Line::from(format!(
                "No {} workers in this chat.",
                label.to_lowercase()
            )));
        }
        if let Some(notice) = menu.notice {
            lines.push(Line::styled(truncate_display(notice, width), warn));
        }
        let footer = if menu.filtering() {
            if menu.invalid_filter() {
                "Ctrl+U  Reset    Esc  Clear filter".to_string()
            } else {
                "Enter  Apply filter    Ctrl+U  Reset    Esc  Clear".to_string()
            }
        } else if pointer
            .as_deref()
            .is_some_and(|frame| menu.pointer.again(frame))
        {
            if filter.is_some() {
                "Click again for details    /  Edit    Esc  Clear".to_string()
            } else {
                "Click again for details    F5  Refresh    Esc  Close".to_string()
            }
        } else if filter.is_some() {
            format!(
                "{}  Select   /  Edit   F5  Refresh   Esc  Clear",
                keys.movement
            )
        } else {
            format!(
                "{}  Select   /  Filter   F5  Refresh   Esc  Close",
                keys.movement
            )
        };
        lines.push(Line::styled(footer, theme.muted_style()));
    }
    frame.render_widget(Paragraph::new(lines).style(theme.base()), inner);
    pointer
}
