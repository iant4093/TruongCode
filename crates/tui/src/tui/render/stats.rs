//! Full-width local usage view. A narrow terminal shows the newest weeks,
//! while totals and streaks always cover the entire selected date range.
use super::{
    centered_rect, render_text_block, truncate_display, Block, Clear, Frame, Line, Modifier,
    Paragraph, Span, Style, Text, Theme,
};
use crate::cli::stats::{date, DAY};
use crate::tui::stats::{Period, Report, Status, View};

fn calendar(report: &Report, width: usize, theme: &Theme, large: bool) -> Vec<Line<'static>> {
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
    // Activity levels are ranks among the observed counts, not fixed thresholds.
    let mut heading = Line::styled(truncate_display(&title, width), muted);
    if large {
        heading.spans.extend([
            Span::styled("    Less  · ", muted),
            Span::styled("░ ▒ ", Style::new().fg(theme.secondary)),
            Span::styled("▓ ", Style::new().fg(theme.accent_soft)),
            Span::styled("█", Style::new().fg(theme.accent)),
            Span::styled("  More", muted),
        ]);
    }
    let mut rows = vec![heading];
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

// Each glyph is three cells wide. Separate thousands with one extra
// column. The exact text alongside the digits remains readable by assistive
// tools, and the text-only layout is used if either column would clip.
fn digits(value: u128) -> [String; 3] {
    const DIGITS: [[&str; 3]; 10] = [
        ["█▀█", "█ █", "█▄█"],
        ["▄█ ", " █ ", "▄█▄"],
        ["▀▀█", "█▀▀", "█▄▄"],
        ["▀▀█", " ▀█", "▄▄█"],
        ["█ █", "▀▀█", "  █"],
        ["█▀▀", "▀▀█", "▄▄█"],
        ["█▀▀", "█▀█", "█▄█"],
        ["▀▀█", " ▄▀", " █ "],
        ["█▀█", "█▀█", "█▄█"],
        ["█▀█", "▀▀█", "▄▄█"],
    ];
    let raw = value.to_string();
    let mut lines: [String; 3] = Default::default();
    for (i, byte) in raw.bytes().enumerate() {
        let glyph = DIGITS[usize::from(byte - b'0')];
        for (row, cells) in lines.iter_mut().zip(glyph) {
            if i != 0 {
                row.push(' ');
                if (raw.len() - i).is_multiple_of(3) {
                    row.push(' ');
                }
            }
            row.push_str(cells);
        }
    }
    lines
}

fn headline(report: &Report, width: usize, theme: &Theme, large: bool) -> Vec<Line<'static>> {
    let normal = Style::new().fg(theme.text);
    let bold = normal.fg(theme.secondary).add_modifier(Modifier::BOLD);
    let total = format!(
        "{} tokens{}",
        report.tokens,
        if report.partial_tokens {
            " · recorded only"
        } else {
            ""
        }
    );
    if large && report.tokens > 0 {
        let numbers = digits(report.tokens);
        let captions = [total.as_str(), &report.sessions, &report.metrics];
        let room = numbers[0].chars().count() + 5;
        if captions.iter().all(|s| room + s.chars().count() <= width) {
            return numbers
                .into_iter()
                .zip(captions)
                .enumerate()
                .map(|(i, (row, text))| {
                    Line::from(vec![
                        Span::styled(row, Style::new().fg(theme.accent)),
                        Span::styled("  │  ", Style::new().fg(theme.border)),
                        Span::styled(text.to_owned(), if i == 0 { bold } else { normal }),
                    ])
                })
                .collect();
        }
    }
    let mut lines = render_text_block(&total, width, bold, &[]);
    // Wrap at metric boundaries before splitting a label from its value.
    let mut row = String::new();
    for metric in [&report.sessions, &report.metrics]
        .into_iter()
        .flat_map(|s| s.split(" · "))
    {
        if !row.is_empty() {
            if row.chars().count() + 3 + metric.chars().count() > width {
                lines.extend(render_text_block(&row, width, normal, &[]));
                row.clear();
            } else {
                row.push_str(" · ");
            }
        }
        row.push_str(metric);
    }
    lines.extend(render_text_block(&row, width, normal, &[]));
    lines
}

fn content(menu: &View, width: usize, theme: &Theme, large: bool) -> Vec<Line<'static>> {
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
    lines.extend(headline(report, width, theme, large));
    lines.push(Line::default());
    lines.extend(calendar(report, width, theme, large));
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

pub(super) fn draw(
    frame: &mut Frame,
    menu: &View,
    theme: &Theme,
    graphics: bool,
) -> (usize, usize) {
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
    let rows = content(menu, width, theme, graphics && width >= 70 && page >= 26);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_totals_separate_thousands_without_losing_or_clipping_a_digit() {
        let unique = (0..10)
            .map(digits)
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(unique.len(), 10);
        assert_eq!(digits(0), ["█▀█", "█ █", "█▄█"]);
        for n in [1, 12, 123, 1234, 10000, 1000000, u128::MAX] {
            let count = n.to_string().len();
            let expected = count * 4 - 1 + (count - 1) / 3;
            for row in digits(n) {
                assert_eq!(Span::raw(row).width(), expected);
            }
        }
        let example = digits(1_234_567);
        assert_eq!(example[0], "▄█   ▀▀█ ▀▀█ █ █  █▀▀ █▀▀ ▀▀█");
    }
}
