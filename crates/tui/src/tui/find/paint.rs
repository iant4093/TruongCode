//! A hit is a UTF-8 range in one visible message. Resolve it against the
//! wrapped body on each draw, without counting headers, gutters or style
//! boundaries as additional occurrences.
use super::{
    entry_text, mini, AppState, Hit, Line, Modifier, Pattern, Span, Theme, TranscriptEntry,
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
};
use uuid::Uuid;

/// Keep an accepted position across reflow. No query or reply is retained
/// in the anchor. A changed message or different byte range invalidates it.
#[derive(Debug)]
pub(in crate::tui) struct Focus {
    owner: (Option<Uuid>, u64),
    index: usize,
    range: Range<usize>,
    fingerprint: u64,
}

fn stamp(entry: &TranscriptEntry, matched: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    std::mem::discriminant(entry).hash(&mut hasher);
    if let TranscriptEntry::Assistant { message_id, .. } = entry {
        message_id.hash(&mut hasher);
    }
    matched.hash(&mut hasher);
    hasher.finish()
}

fn message(state: &AppState, index: usize, width: usize) -> Option<Hit<'_>> {
    let hidden = state
        .quiet_mini()
        .then(|| mini::quiet::hidden(state, 0, state.transcript.len()));
    let (role, text) = entry_text(state, index, false, width, hidden.as_ref())?;
    Some(Hit {
        index,
        role,
        text,
        range: 0..0,
        count: 1,
    })
}

impl Focus {
    pub(in crate::tui) fn capture(
        state: &AppState,
        index: usize,
        query: &str,
        occurrence: usize,
    ) -> Option<Self> {
        let hit = message(state, index, state.transcript_width)?;
        let range = Pattern::new(query).ranges(&hit.text).nth(occurrence)?;
        let fingerprint = stamp(state.transcript.get(index)?, &hit.text[range.clone()]);
        Some(Self {
            owner: (state.session_id, state.transcript_epoch),
            index,
            range,
            fingerprint,
        })
    }

    pub(in crate::tui) fn resolve<'a>(&self, state: &'a AppState, width: usize) -> Option<Hit<'a>> {
        if state.follow_latest
            || state.navigation_cursor != Some(self.index)
            || state.selected_tool.is_some()
            || self.owner != (state.session_id, state.transcript_epoch)
        {
            return None;
        }
        let mut hit = message(state, self.index, width)?;
        let matched = hit.text.get(self.range.clone())?;
        if stamp(state.transcript.get(self.index)?, matched) != self.fingerprint {
            return None;
        }
        hit.range = self.range.clone();
        Some(hit)
    }
}

// Markdown removes delimiters and wraps words across rows. Bound the lookahead
// for a generated or omitted span: do not repeatedly search the whole message.
fn locate(source: &str, piece: &str) -> Option<usize> {
    let body = source.trim_start();
    let skipped = source.len() - body.len();
    if body.starts_with(piece) {
        return Some(skipped);
    }
    let end = body.floor_char_boundary(piece.len().saturating_add(256).min(body.len()));
    let offset = body[..end].find(piece)?;
    let prefix = &body[..offset];
    prefix
        .chars()
        .all(|ch| ch.is_whitespace() || ch.is_ascii_punctuation() || ch.is_ascii_digit())
        .then_some(skipped + offset)
}

fn mark(span: &Span<'_>, range: Range<usize>, theme: &Theme) -> Vec<Span<'static>> {
    let style = span.style;
    let selected = style
        .fg(theme.ink)
        .bg(theme.accent)
        .add_modifier(Modifier::UNDERLINED | Modifier::BOLD);
    let content = span.content.as_ref();
    let mut out = Vec::with_capacity(3);
    if range.start > 0 {
        out.push(Span::styled(content[..range.start].to_owned(), style));
    }
    out.push(Span::styled(content[range.clone()].to_owned(), selected));
    if range.end < content.len() {
        out.push(Span::styled(content[range.end..].to_owned(), style));
    }
    out
}

impl Hit<'_> {
    pub(in crate::tui) fn paint(
        &self,
        state: &AppState,
        starts: &[usize],
        lines: &mut [Line<'static>],
        theme: &Theme,
    ) -> Option<usize> {
        let compact = state.mini_replay.is_some();
        let entry = state.transcript.get(self.index)?;
        let summary = matches!(entry, TranscriptEntry::Compaction { .. });
        let first = *starts.get(self.index)? + usize::from(!compact || summary);
        let end = starts.get(self.index + 1).copied().unwrap_or(lines.len());
        let prefix =
            usize::from(matches!(entry, TranscriptEntry::User { .. }) || (compact && !summary));
        let mut cursor = 0;
        let mut target = None;
        for (relative, line) in lines.get_mut(first..end)?.iter_mut().enumerate() {
            let mut marks = Vec::new();
            for (index, span) in line.spans.iter().enumerate().skip(prefix) {
                let visible = span.content.trim();
                if visible.is_empty() {
                    continue;
                }
                let Some(offset) = locate(&self.text[cursor..], visible) else {
                    continue;
                };
                let start = cursor + offset;
                cursor = start + visible.len();
                let left = start.max(self.range.start);
                let right = cursor.min(self.range.end);
                if left < right {
                    let indent = span.content.len() - span.content.trim_start().len();
                    let range = (indent + left - start)..(indent + right - start);
                    marks.push((index, range));
                    target.get_or_insert(first + relative);
                }
                if cursor >= self.range.end {
                    break;
                }
            }
            for (index, range) in marks.into_iter().rev() {
                let pieces = mark(&line.spans[index], range, theme);
                line.spans.splice(index..=index, pieces);
            }
            if cursor >= self.range.end {
                break;
            }
        }
        target
    }
}
