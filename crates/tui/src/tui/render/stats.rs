//! Full-width local usage view. A narrow terminal shows the newest weeks,
//! while totals and streaks always cover the entire selected date range.
use super::{
    centered_rect, render_text_block, truncate_display, Block, Clear, Frame, Line, Modifier,
    Paragraph, Span, Style, Text, Theme,
};
use crate::cli::stats::{date, DAY};
use crate::tui::stats::{Period, Report, Status, View};

fn calendar(report: &Report, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let muted = theme.muted_style();
    // 1970-01-01 was Thursday. Use a Monday-first UTC calendar.
    let monday = |day: i64| day - (day + 3).rem_euclid(7);
    let end = monday(report.last_day);
    let origin = monday(report.first_day);
    let weeks = (width.saturating_sub(4) / 2).clamp(1, 53);
    let start = origin.max(end - 7 * weeks.saturating_sub(1) as i64);
    let title = if start > origin {
        format!("Replies · last {weeks} weeks")
    } else {
        "Replies by day".into()
    };
    let mut rows = vec![Line::styled(truncate_display(&title, width), muted)];
    // Label months by the Thursday of each week. Keep partial weeks
    // within the selected range and omit labels that have no room.
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut labels = String::from("    ");
    let mut previous = None;
    for (i, week) in (start..=end).step_by(7).enumerate() {
        let middle = (week + 3).clamp(report.first_day, report.last_day);
        let month = date(middle * DAY)
            .get(5..7)
            .and_then(|m| m.parse::<usize>().ok());
        let pos = 4 + 2 * i;
        if month != previous && pos >= labels.len() && pos + 3 <= width {
            if let Some(label) = month.and_then(|m| months.get(m.saturating_sub(1))) {
                labels.push_str(&" ".repeat(pos - labels.len()));
                labels.push_str(label);
            }
        }
        previous = month;
    }
    if labels.len() > 4 {
        rows.push(Line::styled(labels, muted));
    }
    for (n, label) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        .iter()
        .enumerate()
    {
        let mut row = vec![Span::styled(format!("{label} "), muted)];
        for week in (start..=end).step_by(7) {
            let day = week + n as i64;
            if day < report.first_day || day > report.last_day {
                row.push(Span::raw("  "));
                continue;
            }
            let count = report
                .activity
                .binary_search_by_key(&day, |a| a.0)
                .map_or(0, |idx| report.activity[idx].1);
            let (cell, color) = match count {
                0 => ("· ", theme.muted),
                1 => ("░ ", theme.secondary),
                2 => ("▒ ", theme.secondary),
                3 => ("▓ ", theme.accent_soft),
                _ => ("█ ", theme.accent),
            };
            row.push(Span::styled(cell, Style::new().fg(color)));
        }
        rows.push(Line::from(row));
    }
    rows
}

fn content(menu: &View, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let normal = Style::new().fg(theme.text);
    let bold = normal.fg(theme.secondary).add_modifier(Modifier::BOLD);
    let report = match &menu.status {
        Status::Loading | Status::Queued => {
            return render_text_block(
                "Gathering workspace statistics…",
                width,
                theme.muted_style(),
                &[],
            )
        }
        Status::Failed => {
            return render_text_block(
                "Could not load workspace statistics. Press r to retry.",
                width,
                normal.fg(theme.error),
                &[],
            )
        }
        Status::Ready(report) => report,
    };
    let last = date(report.last_day * DAY);
    let dates = match menu.period {
        Period::All => format!("All saved history through {last} UTC"),
        _ => format!("{} – {last} UTC", date(report.first_day * DAY)),
    };
    let mut lines = render_text_block(&dates, width, theme.muted_style(), &[]);
    if !report.has_history {
        lines.extend(render_text_block(
            "No saved activity in this range.",
            width,
            normal,
            &[],
        ));
        return lines;
    }
    lines.extend(render_text_block(
        &format!("{} tokens", report.tokens),
        width,
        bold,
        &[],
    ));
    lines.extend(render_text_block(&report.metrics, width, normal, &[]));
    lines.push(Line::default());
    lines.extend(calendar(report, width, theme));
    for section in &report.summary {
        lines.extend(render_text_block(section, width, normal, &[]));
    }
    for (heading, rows) in [("Models", &report.models), ("Tool calls", &report.tools)] {
        if !rows.is_empty() {
            lines.push(Line::default());
            lines.push(Line::styled(heading, bold));
            for row in rows {
                lines.extend(render_text_block(row, width, normal, &[]));
            }
        }
    }
    lines
}

pub(super) fn draw(frame: &mut Frame, menu: &View, theme: &Theme) -> (usize, usize) {
    let area = frame.area();
    frame.render_widget(Clear, area);
    frame.render_widget(Block::new().style(theme.base()), area);
    if area.width < 10 || area.height < 3 {
        frame.render_widget(Paragraph::new("Stats · Esc"), area);
        return (1, 0);
    }
    let rect = centered_rect(area, area.width.saturating_sub(2).min(112), area.height);
    let width = usize::from(rect.width);
    let page = usize::from(rect.height - 2);
    let rows = content(menu, width, theme);
    let limit = rows.len().saturating_sub(page);
    let offset = menu.offset.min(limit);
    let period = menu.period.label();
    let title = if width >= 35 {
        format!("Workspace statistics · {period}")
    } else {
        format!("Stats · {period}")
    };
    let mut lines = vec![Line::styled(
        truncate_display(&title, width),
        Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
    )];
    lines.extend(rows.into_iter().skip(offset).take(page));
    lines.resize(page + 1, Line::default());
    let hints = if width >= 48 {
        "Esc back   ← → range   r refresh   ↑ ↓ scroll"
    } else {
        "Esc   ← → range   r refresh"
    };
    let more = if offset < limit {
        "▼ "
    } else if offset > 0 {
        "▲ "
    } else {
        ""
    };
    lines.push(Line::styled(
        truncate_display(&format!("{more}{hints}"), width),
        theme.muted_style(),
    ));
    frame.render_widget(Paragraph::new(Text::from(lines)), rect);
    (page, limit)
}
