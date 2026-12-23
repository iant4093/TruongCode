//! Only painted body text can be selected. Source text can restore soft
//! wraps and tabs when it matches the entire displayed body. A hidden
//! Markdown target is never a candidate for restoration.

use super::{
    AppState, Gesture, Guard, Projection, TranscriptEntry, Zeroizing, FOOTER, GUTTER, HEADER,
    PRIVATE, STALE,
};
use crate::tui::{aside, markdown, render, theme::Theme};
use ratatui::text::Line;
use std::ops::Range;

fn check_source(state: &AppState, index: usize, guard: &Guard) -> Result<(), &'static str> {
    let entry = &state.transcript[index];
    if let TranscriptEntry::User { text } = entry {
        return (aside::printable(text)
            && guard.safe(text)
            && guard.safe(&markdown::search_text(text, true)))
        .then_some(())
        .ok_or(PRIVATE);
    }
    // A tool or notice can split one answer in the middle of a credential.
    // Check all parts around the selected reply, without copying them out.
    let boundary = |entry: &TranscriptEntry| {
        matches!(
            entry,
            TranscriptEntry::User { .. }
                | TranscriptEntry::Compaction { .. }
                | TranscriptEntry::TurnSummary(_)
        )
    };
    let first = state.transcript[..index]
        .iter()
        .rposition(boundary)
        .map_or(0, |n| n + 1);
    let mut text = super::super::Text::default();
    for part in state.transcript[first..]
        .iter()
        .take_while(|entry| !boundary(entry))
    {
        if let TranscriptEntry::Assistant { text: body, .. } = part {
            if !guard.safe(body) {
                return Err(PRIVATE);
            }
            text.append("", body, None)?;
        }
    }
    (guard.safe(&text.output)
        && guard.safe(&text.unformatted)
        && guard.safe(&markdown::search_text(
            &text.unformatted,
            state.view.markdown_source,
        )))
    .then_some(())
    .ok_or(PRIVATE)
}

fn restore_tabs(raw: &str, range: Range<usize>) -> Zeroizing<String> {
    let mut selected = Zeroizing::new(String::new());
    let mut pos = 0;
    for c in raw.chars() {
        if pos >= range.end {
            break;
        }
        let next = pos + if c == '\t' { 4 } else { c.len_utf8() };
        if next > range.start {
            if c == '\t' && (pos < range.start || next > range.end) {
                selected.push_str(&"    "[..next.min(range.end) - pos.max(range.start)]);
            } else {
                selected.push(c);
            }
        }
        pos = next;
    }
    selected
}

/// Match only ordinary code panels. Fenced diffs have their own geometry,
/// including deliberately clipped lines, and are copied literally.
fn code_panel(raw: &str, mut ordinal: usize) -> Option<&str> {
    let mut lines = raw.split_inclusive('\n');
    let mut cursor = 0;
    while let Some(open) = lines.next() {
        cursor += open.len();
        let Some((marker, lang)) = markdown::fence_open(open.trim_start()) else {
            continue;
        };
        let start = cursor;
        let mut end = raw.len();
        for line in lines.by_ref() {
            let offset = cursor;
            cursor += line.len();
            if markdown::fence_closing(line.trim_start(), &marker) {
                end = offset;
                break;
            }
        }
        if !matches!(lang.as_deref(), Some("diff" | "patch")) {
            if ordinal == 0 {
                return raw.get(start..end);
            }
            ordinal -= 1;
        }
    }
    None
}

fn align_code(
    raw: &str,
    body: &[Line<'_>],
    first: (usize, usize),
    last: (usize, usize),
) -> Option<Zeroizing<String>> {
    let header = |line: &Line<'_>| {
        line.spans
            .first()
            .is_some_and(|span| span.content == HEADER)
    };
    let start = body[..first.0].iter().rposition(header)?;
    let ordinal = body[..start].iter().filter(|line| header(line)).count();
    let raw = code_panel(raw, ordinal)?;
    let panel = &body[start + 1..];
    let end = panel.iter().position(|line| {
        line.spans
            .first()
            .is_some_and(|span| span.content == FOOTER)
    })?;
    let first = (first.0 - (start + 1), first.1);
    let last = (last.0 - (start + 1), last.1);
    align(raw, &panel[..end], first, last, true)
}

fn align(
    raw: &str,
    body: &[Line<'_>],
    first: (usize, usize),
    last: (usize, usize),
    code: bool,
) -> Option<Zeroizing<String>> {
    let expanded = Zeroizing::new(raw.replace('\t', "    "));
    let range = aligned_range(&expanded, body, first, last, code)?;
    Some(restore_tabs(raw, range))
}

// Return exact byte offsets before tab restoration. The click path needs
// both sides of the hit in the same source, even across soft wraps.
pub(super) fn aligned_range(
    expanded: &str,
    body: &[Line<'_>],
    first: (usize, usize),
    last: (usize, usize),
    code: bool,
) -> Option<Range<usize>> {
    let (mut start, mut end) = (None, None);
    let mut position = 0;
    for (n, line) in body.iter().enumerate() {
        let line = Zeroizing::new(line.to_string());
        let printed = if code {
            line.strip_prefix(GUTTER)?
        } else {
            line.as_str()
        };
        if printed.is_empty() && !code {
            continue;
        }
        // Wrapping drops whitespace at a word break. Do not skip any
        // other character, including punctuation concealed by Markdown.
        let rest = expanded.get(position..)?;
        let gap = rest.len() - rest.trim_start_matches([' ', '\n']).len();
        let indent = printed.len() - printed.trim_start_matches(' ').len();
        let offset = position
            + if code {
                usize::from(n > 0 && rest.starts_with('\n'))
            } else {
                gap.checked_sub(indent)?
            };
        if !expanded.get(offset..)?.starts_with(printed) {
            return None;
        }
        if n == first.0 {
            start = Some(offset + first.1);
        }
        if n == last.0 {
            end = Some(offset + last.1);
        }
        position = offset + printed.len();
    }
    if !expanded
        .get(position..)?
        .trim_matches([' ', '\n'])
        .is_empty()
    {
        return None;
    }
    Some(start?..end?)
}

pub(super) fn selected(
    state: &AppState,
    map: &Projection,
    g: &Gesture,
    guard: &Guard,
) -> Result<Zeroizing<String>, &'static str> {
    let (first, last) = g.ordered();
    let rows = &map.rows[first.row..=last.row];
    let index = rows[0].entry;
    check_source(state, index, guard)?;
    let code = rows[0].code;
    let width = usize::from(map.area.right() - rows[0].x) + if code { 4 } else { 0 };
    let theme = Theme::default();
    let body = if matches!(state.transcript[index], TranscriptEntry::User { .. }) {
        markdown::render_text_block(&g.raw, width, theme.base(), &[])
    } else {
        render::message_body(state, &g.raw, width, &theme)
    };
    let mut visible = Zeroizing::new(String::new());
    let mut flat = Zeroizing::new(String::new());
    for (i, row) in rows.iter().enumerate() {
        let printed = Zeroizing::new(body.get(row.line).ok_or(STALE)?.to_string());
        let shown = if code {
            printed.strip_prefix(GUTTER).ok_or(STALE)?
        } else {
            printed.as_str()
        };
        if row.entry != index
            || row.line != rows[0].line + i
            || row.code != code
            || shown != row.text.as_str()
        {
            return Err(STALE);
        }
        let start = if i == 0 { first.from } else { 0 };
        let end = if i + 1 == rows.len() {
            last.to
        } else {
            row.text.len()
        };
        let part = row.text.get(start..end).ok_or(STALE)?;
        if i > 0 {
            visible.push('\n');
        }
        visible.push_str(part);
        flat.push_str(part);
    }
    if !guard.safe(&flat) || !guard.safe(&visible) {
        return Err(PRIVATE);
    }
    let start = (rows[0].line, first.from);
    let end = (map.rows[last.row].line, last.to);
    let result = if code {
        align_code(&g.raw, &body, start, end)
    } else {
        align(&g.raw, &body, start, end, false).or_else(|| {
            let shown = markdown::search_text(
                &g.raw,
                rows[0].reply.is_none() || state.view.markdown_source,
            );
            align(&shown, &body, start, end, false)
        })
    };
    Ok(result.unwrap_or(visible))
}
