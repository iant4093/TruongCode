//! Keep usage metrics together, stacking only rows that would wrap on stdout.
use std::io::{self, IsTerminal, Write};

use ratatui::{style::Style, text::Span};

use super::super::display;

const SEP: &str = " · ";

pub(in crate::cli) fn columns() -> Option<usize> {
    io::stdout()
        .is_terminal()
        .then(|| measured(false).filter(|&n| n != 0).unwrap_or(80))
}

pub(in crate::cli) fn error_columns() -> Option<usize> {
    io::stderr()
        .is_terminal()
        .then(|| measured(true).filter(|&n| n != 0).unwrap_or(80))
}

#[cfg(unix)]
fn measured(stderr: bool) -> Option<usize> {
    let fd = if stderr {
        libc::STDERR_FILENO
    } else {
        libc::STDOUT_FILENO
    };
    let mut size = libc::winsize {
        ws_col: 0,
        ws_row: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ writes only this live winsize. Measure the actual stream
    // because the controlling terminal may be a different device.
    let ok = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut size) };
    (ok == 0).then_some(usize::from(size.ws_col))
}

#[cfg(not(unix))]
fn measured(_stderr: bool) -> Option<usize> {
    crossterm::terminal::size()
        .ok()
        .map(|(n, _)| usize::from(n))
}

pub(in crate::cli) fn cells(s: &str) -> usize {
    Span::raw(s).width()
}

pub(super) fn section(
    out: &mut impl Write,
    columns: Option<usize>,
    title: &str,
    limit: usize,
    total: usize,
) -> io::Result<()> {
    writeln!(out)?;
    let heading = format!("{title} · showing {} of {total}", limit.min(total));
    line(out, columns.unwrap_or(usize::MAX), &heading)
}

pub(super) fn item(
    out: &mut impl Write,
    columns: Option<usize>,
    name: &str,
    detail: &str,
) -> io::Result<()> {
    let Some(width) = columns else {
        return writeln!(out, "  {name} · {detail}");
    };
    let name = display::label(name);
    if 2 + cells(&name) + cells(SEP) + cells(detail) <= width {
        return writeln!(out, "  {name} · {detail}");
    }
    let indent = if width >= 20 { "  " } else { "" };
    let detail = match detail.split_once(SEP) {
        Some((first, rest)) if indent.len() + cells(&name) + cells(SEP) + cells(first) <= width => {
            writeln!(out, "{indent}{name}{SEP}{first}")?;
            rest
        }
        _ => {
            wrap(out, width, indent, &name)?;
            detail
        }
    };
    line(out, width, &format!("{indent}{indent}{detail}"))
}

// The calendar already fits. Elsewhere prefer breaks between complete metrics,
// then between words in a long advisory, and only then inside a long identifier.
pub(in crate::cli) fn line(out: &mut impl Write, width: usize, text: &str) -> io::Result<()> {
    if cells(text) <= width {
        return writeln!(out, "{text}");
    }
    let plain = text.trim_start();
    let indent = if width >= 20 {
        &text[..text.len() - plain.len()]
    } else {
        ""
    };
    let follow = if width >= 20 && indent.is_empty() {
        "  "
    } else {
        indent
    };
    let mut padding = indent;
    let mut row = String::new();
    for field in plain.split(SEP) {
        if !row.is_empty() && padding.len() + cells(&row) + cells(SEP) + cells(field) > width {
            wrap(out, width, padding, &row)?;
            row.clear();
            padding = follow;
        }
        if !row.is_empty() {
            row.push_str(SEP);
        }
        row.push_str(field);
    }
    wrap(out, width, padding, &row)
}

pub(in crate::cli) fn wrap(
    out: &mut impl Write,
    width: usize,
    padding: &str,
    mut text: &str,
) -> io::Result<()> {
    let room = width.saturating_sub(padding.len());
    loop {
        let mut taken = 0;
        let mut end = 0;
        let mut space = 0;
        for part in Span::raw(text).styled_graphemes(Style::default()) {
            taken += cells(part.symbol);
            if part.symbol == " " {
                space = end;
            }
            if taken > room && end > 0 {
                break;
            }
            end += part.symbol.len();
        }
        if end == text.len() {
            return writeln!(out, "{padding}{text}");
        }
        let cut = if space > 0 { space } else { end };
        writeln!(out, "{padding}{}", &text[..cut])?;
        text = text[cut..].trim_start();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_identifiers_wrap_at_grapheme_edges_without_losing_columns_or_values() {
        let name = "界x👨‍👩‍👦e\u{301}".repeat(20);
        for width in [12, 20, 21, 40, 60, 80, 120] {
            let mut out = Vec::new();
            item(
                &mut out,
                Some(width),
                &name,
                "4 steps · 4294967295 in · $0.123456",
            )
            .unwrap();
            let text = String::from_utf8(out).unwrap();
            assert!(text.lines().all(|line| cells(line) <= width));
            let mut joined = String::new();
            for line in text.lines().take_while(|s| !s.contains("4 steps")) {
                let part = line.trim_start();
                assert!(!part.starts_with(['\u{301}', '\u{200d}', '👩', '👦']));
                assert!(!part.ends_with(['e', '\u{200d}', '👨', '👩']));
                joined.push_str(part);
            }
            assert_eq!(joined, name, "{width}");
            assert!(text.contains("4294967295"));
            assert!(text.contains("$0.123456"));
        }
    }
}
