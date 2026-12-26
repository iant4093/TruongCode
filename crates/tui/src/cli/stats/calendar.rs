//! A terminal-only accent for the activity calendar. Unknown backgrounds
//! and plain output use the same five shade characters without controls.
use std::io::{self, Write};

use super::{date, levels, Report, DAY};

pub(super) type Palette = &'static [&'static str; 4];

const DARK: Palette = &["117;99;87", "161;125;102", "206;152;116", "250;178;131"];
const LIGHT: Palette = &["153;169;192", "122;155;200", "90;140;208", "59;125;216"];

fn palette() -> Option<Palette> {
    if std::env::var_os("NO_COLOR").is_some()
        || std::env::var("TERM").is_ok_and(|term| term.trim().eq_ignore_ascii_case("dumb"))
    {
        return None;
    }
    let hint = std::env::var("COLORFGBG").ok()?;
    let background = hint.rsplit(';').next()?.trim().parse::<u8>().ok()?;
    Some(if background >= 7 { LIGHT } else { DARK })
}

fn cell(out: &mut impl Write, palette: Option<Palette>, level: usize) -> io::Result<()> {
    let glyph = ['·', '░', '▒', '▓', '█'][level];
    match palette {
        None => write!(out, "{glyph}"),
        Some(_) if level == 0 => write!(out, "\x1b[2m{glyph}\x1b[22m"),
        Some(colors) => write!(out, "\x1b[38;2;{}m{glyph}\x1b[39m", colors[level - 1]),
    }
}

pub(super) fn render(
    out: &mut impl Write,
    report: &Report,
    columns: Option<usize>,
) -> io::Result<()> {
    draw(
        out,
        report,
        columns.unwrap_or(80),
        columns.and_then(|_| palette()),
    )
}

// A column is a Monday-first calendar week. Clip only the picture, never the
// totals, streak or JSON rows. Piped output gets a predictable width.
pub(super) fn draw(
    out: &mut impl Write,
    report: &Report,
    width: usize,
    palette: Option<Palette>,
) -> io::Result<()> {
    if width < 20 {
        return Ok(());
    }
    let Some(&(first_reply, _)) = report.stats.activity.first() else {
        return writeln!(out, "No replies recorded.");
    };
    let first = if report.from_ms == 0 {
        first_reply
    } else if let Some(labels) = &report.local {
        labels.first.div_euclid(DAY)
    } else {
        report.from_ms / DAY
    };
    let last = report
        .local
        .as_ref()
        .map_or(report.to_ms_exclusive - 1, |labels| labels.last)
        .div_euclid(DAY);
    // An explicit offset range can cross midnight backwards. Include the
    // entire ordered span of reply days even if the endpoint dates reverse.
    let first = first.min(first_reply);
    let last = last.max(
        report
            .stats
            .activity
            .last()
            .map_or(first_reply, |row| row.0),
    );
    let monday = |day: i64| day - (day + 3).rem_euclid(7);
    let end = monday(last);
    let weeks = (width - 4).min(53);
    let start = monday(first).max(end - 7 * (weeks - 1) as i64);
    if start > monday(first) {
        if width < 32 {
            writeln!(out, "Replies · last {weeks}w")?;
        } else {
            writeln!(out, "Replies by day · last {weeks} weeks")?;
        }
    } else {
        writeln!(out, "Replies by day")?;
    }
    let shades = levels(&report.stats.activity);
    let mut months = "    ".to_owned();
    let mut previous = None;
    for (i, week) in (start..=end).step_by(7).enumerate() {
        let middle = (week + 3).clamp(first, last);
        let month = date(middle * DAY)
            .get(5..7)
            .and_then(|s| s.parse::<usize>().ok());
        let position = 4 + i;
        if month != previous && months.len() <= position && position + 3 <= 4 + weeks {
            const MONTHS: [&str; 12] = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ];
            if let Some(label) = month.and_then(|m| MONTHS.get(m.saturating_sub(1))) {
                months.push_str(&" ".repeat(position - months.len()));
                months.push_str(label);
            }
        }
        previous = month;
    }
    writeln!(out, "{months}")?;
    for (offset, name) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        .iter()
        .enumerate()
    {
        write!(out, "{name} ")?;
        for week in (start..=end).step_by(7) {
            let day = week + offset as i64;
            if day < first || day > last {
                write!(out, " ")?;
            } else {
                let level = shades
                    .binary_search_by_key(&day, |entry| entry.0)
                    .map_or(0, |index| shades[index].1);
                cell(out, palette, level)?;
            }
        }
        writeln!(out)?;
    }
    write!(out, "    less ")?;
    for level in 0..=4 {
        cell(out, palette, level)?;
    }
    writeln!(out, " more")
}
