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

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Purpose {
    Copy,
    Ask,
}

impl Purpose {
    fn safe(self, guard: &Guard, text: &str) -> bool {
        match self {
            Self::Copy => guard.safe(text),
            Self::Ask => guard.safe_selection_fragment(text),
        }
    }
}

pub(super) fn check_source(
    state: &AppState,
    index: usize,
    guard: &Guard,
    purpose: Purpose,
) -> Result<(), &'static str> {
    let entry = &state.transcript[index];
    if let TranscriptEntry::User { text } = entry {
        return ((purpose == Purpose::Ask || aside::printable(text))
            && purpose.safe(guard, text)
            && purpose.safe(guard, &markdown::search_text(text, true)))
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
    let mut joined = Zeroizing::new(String::new());
    for part in state.transcript[first..]
        .iter()
        .take_while(|entry| !boundary(entry))
    {
        if let TranscriptEntry::Assistant { text: body, .. } = part {
            if !purpose.safe(guard, body) {
                return Err(PRIVATE);
            }
            if purpose == Purpose::Ask {
                // Clipboard text disallows joiners. Verify both versions
                // of a joined answer without changing the selected bytes.
                if joined.len().saturating_add(body.len()) > super::MAX_BYTES {
                    return Err(PRIVATE);
                }
                joined.push_str(body.trim());
                text.append("", &Zeroizing::new(body.replace('\u{200d}', "")), None)?;
            } else {
                text.append("", body, None)?;
            }
        }
    }
    if !joined.is_empty()
        && joined.as_str() != text.unformatted.as_str()
        && (!guard.safe_selection_fragment(&joined)
            || !guard.safe_selection_fragment(&markdown::search_text(
                &joined,
                state.view.markdown_source,
            )))
    {
        return Err(PRIVATE);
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

fn restore_tabs(raw: &str, range: Range<usize>, purpose: Purpose) -> Option<Zeroizing<String>> {
    let mut selected = Zeroizing::new(String::new());
    let mut pos = 0;
    for c in raw.chars() {
        if pos >= range.end {
            break;
        }
        let next = pos + if c == '\t' { 4 } else { c.len_utf8() };
        if next > range.start {
            if c == '\t' && (pos < range.start || next > range.end) {
                if purpose == Purpose::Ask {
                    return None;
                }
                selected.push_str(&"    "[..next.min(range.end) - pos.max(range.start)]);
            } else {
                selected.push(c);
            }
        }
        pos = next;
    }
    Some(selected)
}

// Only restore source bytes if the renderer identified this exact panel,
// including its ordinary, unclipped frame. A diff never owns such a panel.
fn align_code(
    panel: markdown::CodePanel<'_>,
    body: &[Line<'_>],
    first: (usize, usize),
    last: (usize, usize),
    purpose: Purpose,
) -> Option<Zeroizing<String>> {
    let start = panel.rows.start + 1;
    let [header, code @ .., footer] = body.get(panel.rows)? else {
        return None;
    };
    if header.spans.first()?.content != HEADER || footer.spans.first()?.content != FOOTER {
        return None;
    }
    let first = (first.0.checked_sub(start)?, first.1);
    let last = (last.0.checked_sub(start)?, last.1);
    align(panel.source, code, first, last, true, purpose)
}

fn align(
    raw: &str,
    body: &[Line<'_>],
    first: (usize, usize),
    last: (usize, usize),
    code: bool,
    purpose: Purpose,
) -> Option<Zeroizing<String>> {
    let expanded = Zeroizing::new(raw.replace('\t', "    "));
    let range = aligned_range(&expanded, body, first, last, code)?;
    restore_tabs(raw, range, purpose)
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
    purpose: Purpose,
) -> Result<Zeroizing<String>, &'static str> {
    let (first, last) = g.ordered();
    let rows = &map.rows[first.row..=last.row];
    let index = rows[0].entry;
    check_source(state, index, guard, purpose)?;
    let code = rows[0].code;
    let width = usize::from(map.area.right() - rows[0].x) + if code { 4 } else { 0 };
    let theme = Theme::default();
    let (body, panel) = if matches!(state.transcript[index], TranscriptEntry::User { .. }) {
        (
            markdown::render_text_block(&g.raw, width, theme.base(), &[]),
            None,
        )
    } else if code && !state.view.markdown_source {
        markdown::render_with_panel(
            &g.raw,
            width,
            &theme,
            state.view.diff_wrap,
            false,
            Some(rows[0].line),
        )
    } else {
        (render::message_body(state, &g.raw, width, &theme), None)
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
    if !purpose.safe(guard, &flat) || !purpose.safe(guard, &visible) {
        return Err(PRIVATE);
    }
    let start = (rows[0].line, first.from);
    let end = (map.rows[last.row].line, last.to);
    let result = if code {
        panel.and_then(|panel| align_code(panel, &body, start, end, purpose))
    } else {
        align(&g.raw, &body, start, end, false, purpose)
    };
    // Copy can intentionally use painted Markdown. A paid excerpt must
    // map to the original bytes, including tabs and every line boundary.
    if purpose == Purpose::Ask {
        return result.ok_or("Select literal text or switch to Markdown source.");
    }
    let copied = result.or_else(|| {
        if code {
            return None;
        }
        let shown = markdown::search_text(
            &g.raw,
            rows[0].reply.is_none() || state.view.markdown_source,
        );
        align(&shown, &body, start, end, false, purpose)
    });
    Ok(copied.unwrap_or(visible))
}
