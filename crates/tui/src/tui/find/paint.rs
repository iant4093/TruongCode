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
#[derive(Clone, Debug)]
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
    /// Called only after re-identifying the entire source message in the
    /// new replay. Validate the visible projection and occurrence as well.
    pub(in crate::tui) fn rebind(mut self, state: &AppState, index: usize) -> Option<Self> {
        if self.owner.0 != state.session_id {
            return None;
        }
        self.owner.1 = state.transcript_epoch;
        self.index = index;
        self.resolve(state, state.transcript_width)?;
        Some(self)
    }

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

// Walk the visible source in reading order, including logical table cells.
// Both highlighting and resizing use exactly these projected byte offsets.
fn visit_text(
    text: &str,
    body: &[Line<'static>],
    prefix: usize,
    theme: &Theme,
    mut visit: impl FnMut(usize, usize, &Span<'_>, Range<usize>) -> bool,
) {
    let mut cursor = 0;
    crate::tui::markdown::table::visit(body, prefix, theme, |row, index, span| {
        let visible = span.content.trim();
        if visible.is_empty() {
            return true;
        }
        let Some(offset) = locate(&text[cursor..], visible) else {
            return true;
        };
        let start = cursor + offset;
        cursor = start + visible.len();
        visit(row, index, span, start..cursor)
    });
}

impl Hit<'_> {
    /// Reproject the first visible text of a manually scrolled row. Operate
    /// only on one bounded, unchanged projection. Never search clipped or
    /// folded content for replacement text.
    pub(in crate::tui) fn reflow_line(
        state: &AppState,
        index: usize,
        width: usize,
        lines: &[Line<'static>],
        theme: &Theme,
    ) -> Option<usize> {
        use crate::tui::{export::VisibleText, markdown, render};
        let old_width = state.transcript_width;
        if state.viewport_line == 0 || old_width == width || old_width < 2 {
            return None;
        }
        let compact = state.mini_replay.is_some();
        let header = usize::from(!compact);
        let row = state.viewport_line.checked_sub(header)?;
        let user = match state.transcript.get(index)? {
            TranscriptEntry::User { .. } => true,
            TranscriptEntry::Assistant { message_id, .. }
                if state.stream_assistant != Some(*message_id) =>
            {
                false
            }
            _ => return None,
        };
        let (_, text) = VisibleText::new(state).part(index)?;
        if text.len() > crate::tui::tabs::MAX_BOOKMARK_BYTES {
            return None;
        }
        let old = message(state, index, old_width)?;
        if old.text != message(state, index, width)?.text {
            return None;
        }
        // The regular and Mini prompt gutters both occupy two cells. The
        // compact assistant prefix is added after wrapping, not before.
        let prior = if user {
            markdown::render_text_block(text, old_width, theme.base(), &[Span::raw("  ")])
        } else {
            let prior_width = if compact {
                old_width.saturating_sub(2).max(1)
            } else {
                old_width
            };
            render::message_body(state, text, prior_width, theme)
        };
        let mut anchor = None;
        visit_text(
            &old.text,
            &prior,
            usize::from(user),
            theme,
            |line, _, _, range| {
                if line != row {
                    return true;
                }
                anchor = Some(range.start);
                false
            },
        );
        let anchor = anchor?;
        let mut target = None;
        visit_text(
            &old.text,
            lines.get(header..)?,
            usize::from(user || compact),
            theme,
            |line, _, _, range| {
                if !range.contains(&anchor) {
                    return true;
                }
                target = Some(header + line);
                false
            },
        );
        target
    }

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
        // Background reports have one inline arrow and no sender row.
        let report = matches!(entry, TranscriptEntry::User { text } if opencode_core::agent::starts_with_background_result(text));
        let first = *starts.get(self.index)? + usize::from(!report && (!compact || summary));
        let end = starts.get(self.index + 1).copied().unwrap_or(lines.len());
        let prefix =
            usize::from(matches!(entry, TranscriptEntry::User { .. }) || (compact && !summary));
        let mut target = None;
        let body = lines.get_mut(first..end)?;
        let mut marks = Vec::new();
        visit_text(
            &self.text,
            body,
            prefix,
            theme,
            |row, index, span, visible| {
                let start = visible.start;
                let cursor = visible.end;
                let left = start.max(self.range.start);
                let right = cursor.min(self.range.end);
                if left < right {
                    let indent = span.content.len() - span.content.trim_start().len();
                    let range = (indent + left - start)..(indent + right - start);
                    marks.push((row, index, range));
                    target.get_or_insert(first + row);
                }
                cursor < self.range.end
            },
        );
        // Each row's spans remain ordered left to right even in a grid.
        for (row, index, range) in marks.into_iter().rev() {
            let spans = &mut body[row].spans;
            let pieces = mark(&spans[index], range, theme);
            spans.splice(index..=index, pieces);
        }
        target
    }
}
