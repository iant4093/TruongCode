//! Bounded pipe tables shared by the transcript and Find. Leave malformed
//! or still-streaming rows in the ordinary Markdown path without consuming them.
use super::{
    fence_open, heading_parts, inline_spans, list_item, wrap_line, wrap_prefixed, Theme, WrapMode,
};
use ratatui::{
    layout::Alignment,
    style::{Modifier, Style},
    text::{Line, Span},
};
use std::str::Split;

const MAX_COLUMNS: usize = 16;
const MAX_ROWS: usize = 256;
const MAX_SOURCE: usize = 64 * 1024;
const MAX_CELL: usize = 4096;
const MAX_GRID_LINES: usize = 1024;

pub(super) struct Table {
    align: Vec<Alignment>,
    rows: Vec<Vec<Line<'static>>>,
}

fn cells(raw: &str) -> Option<Vec<String>> {
    if raw.len() > MAX_SOURCE || !raw.contains('|') {
        return None;
    }
    let row = raw.trim();
    let mut cells = Vec::new();
    let mut push = |s: &str| {
        if cells.len() == MAX_COLUMNS || s.len() > MAX_CELL {
            return None;
        }
        cells.push(s.trim().replace("\\|", "|"));
        Some(())
    };
    let mut start = 0;
    let mut code = 0;
    let mut chars = row.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        match ch {
            '\\' if chars
                .peek()
                .is_some_and(|(_, ch)| matches!(ch, '\\' | '|' | '`')) =>
            {
                chars.next();
            }
            '`' => {
                let mut run = 1;
                while chars.next_if(|(_, ch)| *ch == '`').is_some() {
                    run += 1;
                }
                if code == 0 {
                    code = run;
                } else if code == run {
                    code = 0;
                }
            }
            '|' if code == 0 => {
                if at > 0 {
                    push(&row[start..at])?;
                }
                start = at + 1;
            }
            _ => {}
        }
    }
    if code != 0 || start == 0 {
        return None;
    }
    if start < row.len() {
        push(&row[start..])?;
    }
    (!cells.is_empty()).then_some(cells)
}

fn alignment(marker: &str) -> Option<Alignment> {
    let body = marker.strip_prefix(':').unwrap_or(marker);
    let body = body.strip_suffix(':').unwrap_or(body);
    if body.is_empty() || !body.bytes().all(|b| b == b'-') {
        return None;
    }
    Some(match (marker.starts_with(':'), marker.ends_with(':')) {
        (true, true) => Alignment::Center,
        (false, true) => Alignment::Right,
        _ => Alignment::Left,
    })
}

fn starts_block(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with('>')
        || heading_parts(trimmed).is_some()
        || list_item(trimmed).is_some()
        || fence_open(trimmed).is_some()
}

pub(super) fn parse<'a>(header: &str, lines: &mut Split<'a, char>, theme: &Theme) -> Option<Table> {
    if header.len() > MAX_SOURCE || !header.contains('|') {
        return None;
    }
    let mut rest = lines.clone();
    let delimiter = rest.next()?;
    let mut remaining = MAX_SOURCE.checked_sub(header.len() + delimiter.len())?;
    if !delimiter.contains('-') || !delimiter.contains('|') {
        return None;
    }
    if starts_block(header) {
        return None;
    }
    let align = cells(delimiter)?
        .iter()
        .map(|cell| alignment(cell))
        .collect::<Option<Vec<_>>>()?;
    let titles = cells(header)?;
    if titles.len() != align.len() || titles.iter().all(String::is_empty) {
        return None;
    }
    let styled = |values: Vec<String>, style| {
        values
            .into_iter()
            .map(|value| Line::from(inline_spans(&value, style, theme)))
            .collect()
    };
    let mut rows = vec![styled(
        titles,
        Style::new()
            .fg(theme.accent_soft)
            .add_modifier(Modifier::BOLD),
    )];
    *lines = rest.clone();
    while rows.len() < MAX_ROWS {
        let Some(raw) = rest
            .next()
            .filter(|s| s.len() <= remaining && !starts_block(s))
        else {
            break;
        };
        let Some(values) = cells(raw).filter(|values| values.len() == align.len()) else {
            break;
        };
        remaining -= raw.len();
        rows.push(styled(values, Style::new().fg(theme.text)));
        *lines = rest.clone();
    }
    Some(Table { align, rows })
}

fn decoration(theme: &Theme) -> Style {
    Style::new().fg(theme.border).add_modifier(Modifier::DIM)
}

impl Table {
    pub(super) fn append_text(&self, out: &mut String) {
        for (n, cell) in self.rows.iter().flatten().enumerate() {
            if n > 0 {
                out.push('\n');
            }
            for span in &cell.spans {
                out.push_str(&span.content);
            }
        }
    }

    pub(super) fn render(self, width: usize, theme: &Theme) -> Vec<Line<'static>> {
        let border = decoration(theme);
        self.grid(width, border)
            .unwrap_or_else(|| self.stacked(width, border))
    }

    fn widths(&self, width: usize) -> Option<Vec<usize>> {
        let count = self.align.len();
        let mut available = width.min(320).checked_sub(3 * count + 1)?;
        let mut widths = vec![1; count];
        for row in &self.rows {
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = (*width).max(cell.width());
            }
        }
        // Fit small columns first to leave the remaining space for descriptions.
        let mut order: Vec<_> = (0..count).collect();
        order.sort_unstable_by_key(|i| (widths[*i], *i));
        for (at, i) in order.into_iter().enumerate() {
            let share = available / (count - at);
            if share < widths[i].min(5) {
                return None;
            }
            widths[i] = widths[i].min(share);
            available -= widths[i];
        }
        Some(widths)
    }

    fn grid(&self, width: usize, border: Style) -> Option<Vec<Line<'static>>> {
        let widths = self.widths(width)?;
        let parts: Vec<_> = widths.iter().map(|n| "─".repeat(n + 2)).collect();
        let rule = |left, joint: &str, right| {
            Line::from(Span::styled(
                format!("{left}{}{right}", parts.join(joint)),
                border,
            ))
            .left_aligned()
        };
        let mut out = vec![rule('┌', "┬", '┐')];
        for (row, cells) in self.rows.iter().enumerate() {
            if row > 0 {
                out.push(rule('├', "┼", '┤'));
            }
            let mut wrapped: Vec<_> = cells
                .iter()
                .zip(&widths)
                .map(|(cell, width)| {
                    wrap_line(cell.clone(), *width, WrapMode::Word, &[]).into_iter()
                })
                .collect();
            let height = wrapped.iter().map(ExactSizeIterator::len).max()?;
            if out.len() + height + 1 > MAX_GRID_LINES {
                return None;
            }
            for _ in 0..height {
                let mut spans = Vec::new();
                for (i, lines) in wrapped.iter_mut().enumerate() {
                    let line = lines.next().unwrap_or_default();
                    let padding = widths[i].checked_sub(line.width())?;
                    let left = match self.align[i] {
                        Alignment::Left => 0,
                        Alignment::Right => padding,
                        Alignment::Center => padding / 2,
                    };
                    spans.push(Span::styled(if i == 0 { "│ " } else { " │ " }, border));
                    if left > 0 {
                        spans.push(Span::styled(" ".repeat(left), border));
                    }
                    spans.extend(line.spans);
                    if padding > left {
                        spans.push(Span::styled(" ".repeat(padding - left), border));
                    }
                }
                spans.push(Span::styled(" │", border));
                out.push(Line::from(spans).left_aligned());
            }
        }
        out.push(rule('└', "┴", '┘'));
        Some(out)
    }

    fn stacked(self, width: usize, border: Style) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        let digits = if self.align.len() > 9 { 2 } else { 1 };
        for (r, row) in self.rows.into_iter().enumerate() {
            if r > 0 {
                out.push(
                    Line::from(Span::styled("─".repeat(width.min(32)), border)).left_aligned(),
                );
            }
            for (i, cell) in row.into_iter().enumerate() {
                if width < digits + 5 {
                    out.extend(wrap_line(cell, width, WrapMode::Word, &[]));
                    continue;
                }
                let label = format!("{:>digits$} · ", i + 1);
                let wrapped = wrap_prefixed(
                    cell,
                    width,
                    WrapMode::Word,
                    &[Span::styled(label, border)],
                    &[Span::styled(" ".repeat(digits + 3), border)],
                );
                out.extend(wrapped.into_iter().map(Line::left_aligned));
            }
        }
        out
    }
}

/// Rebuild only a visible preview containing generated tables or fences. Plain
/// previews continue through the existing line-oriented path.
pub(in crate::tui) fn preview(lines: &[Line<'_>], theme: &Theme) -> Option<String> {
    let border = decoration(theme);
    if !lines
        .iter()
        .any(|line| tagged(line, 0, border) || tagged(line, 0, theme.border_style()))
    {
        return None;
    }
    let mut text = String::new();
    let mut adjacent = None;
    visit(lines, 0, theme, |row, index, span| {
        if adjacent != Some((row, index)) && !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&span.content);
        adjacent = Some((row, index + 1));
        true
    });
    Some(text)
}

fn tagged(line: &Line<'_>, prefix: usize, border: Style) -> bool {
    line.alignment == Some(Alignment::Left)
        && line.spans.get(prefix).is_some_and(|s| s.style == border)
}

/// Find walks a wrapped cell to its end before moving to the next column.
/// A left-aligned line with our decoration style is generated by this module.
/// Plain text, even literal box drawing characters, stays in display order.
pub(in crate::tui) fn visit(
    lines: &[Line<'_>],
    prefix: usize,
    theme: &Theme,
    mut visit: impl FnMut(usize, usize, &Span<'_>) -> bool,
) {
    let border = decoration(theme);
    let grid = |line: &Line<'_>| tagged(line, prefix, border) && line.spans[prefix].content == "│ ";
    let mut row = 0;
    while row < lines.len() {
        let line = &lines[row];
        // Fence headers use an explicit left alignment and a plain border.
        // Table decorations use a dim border. Neither depends on the text.
        if tagged(line, prefix, theme.border_style()) {
            row += 1;
            continue;
        }
        if !grid(line) {
            let decorated = tagged(line, prefix, border);
            for (i, span) in line.spans.iter().enumerate().skip(prefix) {
                if decorated && span.style == border {
                    continue;
                }
                if !visit(row, i, span) {
                    return;
                }
            }
            row += 1;
            continue;
        }
        let mut columns: [Vec<(usize, usize)>; MAX_COLUMNS] = std::array::from_fn(|_| Vec::new());
        let start = row;
        while row < lines.len() && grid(&lines[row]) && row - start < MAX_GRID_LINES {
            let mut column = 0;
            for (i, span) in lines[row].spans.iter().enumerate().skip(prefix + 1) {
                if span.style != border {
                    columns[column].push((row, i));
                } else if span.content == " │ " {
                    column += 1;
                    if column == MAX_COLUMNS {
                        return;
                    }
                }
            }
            row += 1;
        }
        for (row, i) in columns.into_iter().flatten() {
            if !visit(row, i, &lines[row].spans[i]) {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests;
