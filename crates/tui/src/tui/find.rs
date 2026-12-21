//! Literal search stays inside the current, visible transcript. Do not
//! consult older Mini pages, the draft, tool payloads or provider state.
use std::{borrow::Cow, ops::Range};

use super::{
    markdown, mini, render,
    state::{AppState, Overlay, TranscriptEntry},
    theme::Theme,
};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

/// One-to-one folding keeps byte offsets in the original UTF-8 string.
/// Preserve expanding mappings (İ), and unify forms such as σ and ς.
fn fold(ch: char) -> char {
    if ch.is_ascii() {
        return ch.to_ascii_lowercase();
    }
    fn lower(ch: char) -> char {
        let mut chars = ch.to_lowercase();
        match (chars.next(), chars.next()) {
            (Some(c), None) => c,
            _ => ch,
        }
    }
    let ch = lower(ch);
    if ch == 'ı' {
        return ch;
    }
    let mut upper = ch.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(c), None) => lower(c),
        _ => ch,
    }
}

pub(super) fn safe_character(ch: char) -> bool {
    !super::palette::unsafe_character(ch)
}

/// Knuth–Morris–Pratt. Only the short query needs allocation, even for
/// multi-megabyte pastes or a search with a long overlapping prefix.
struct Pattern {
    query: Vec<char>,
    fallback: Vec<usize>,
}

impl Pattern {
    fn new(query: &str) -> Self {
        let query: Vec<_> = query.trim().chars().map(fold).collect();
        let mut fallback = vec![0; query.len()];
        let mut len = 0;
        for i in 1..query.len() {
            while len != 0 && query[i] != query[len] {
                len = fallback[len - 1];
            }
            if query[i] == query[len] {
                len += 1;
            }
            fallback[i] = len;
        }
        Self { query, fallback }
    }

    fn first(&self, text: &str) -> Option<Range<usize>> {
        if self.query.is_empty() {
            return Some(0..0);
        }
        let mut len = 0;
        for (byte, ch) in text.char_indices() {
            let c = fold(ch);
            while len != 0 && self.query[len] != c {
                len = self.fallback[len - 1];
            }
            if self.query[len] != c {
                continue;
            }
            len += 1;
            if len == self.query.len() {
                let end = byte + ch.len_utf8();
                let start = text[..end].char_indices().rev().nth(len - 1)?.0;
                return Some(start..end);
            }
        }
        None
    }
}

pub(super) struct Hit<'a> {
    pub index: usize,
    role: &'static str,
    text: Cow<'a, str>,
    range: Range<usize>,
}

pub(super) fn search<'a>(
    state: &'a AppState,
    prompts_only: bool,
    query: &str,
    width: usize,
) -> Vec<Hit<'a>> {
    let pattern = Pattern::new(query);
    let hidden = (!prompts_only && state.quiet_mini())
        .then(|| mini::quiet::hidden(state, 0, state.transcript.len()));
    state
        .transcript
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(index, entry)| {
            let (role, text) = match entry {
                TranscriptEntry::User { text } => ("You", Cow::Borrowed(text.as_str())),
                _ if prompts_only => return None,
                TranscriptEntry::Assistant { message_id, text }
                    if !hidden.as_ref().is_some_and(|set| set.contains(message_id)) =>
                {
                    ("Reply", render::search_body(state, text, width, None))
                }
                TranscriptEntry::Compaction { summary } if !state.summary_folded(index) => {
                    let shown = render::search_body(state, summary, width, Some(index));
                    ("Summary", shown)
                }
                _ => return None,
            };
            if text.trim().is_empty() {
                return None;
            }
            let range = pattern.first(&text)?;
            Some(Hit {
                index,
                role,
                text,
                range,
            })
        })
        .collect()
}

pub(super) struct Selection {
    pub matches: Vec<usize>,
    pub selected: usize,
}

impl Selection {
    pub(super) fn new(hits: &[Hit<'_>], previous: Option<usize>) -> Self {
        let matches: Vec<_> = hits.iter().map(|hit| hit.index).collect();
        let selected = previous
            .and_then(|index| matches.iter().position(|&i| i == index))
            .unwrap_or(0);
        Self { matches, selected }
    }

    pub(super) fn apply(self, state: &mut AppState) {
        if let Overlay::Navigation {
            matches, selected, ..
        } = &mut state.overlay
        {
            *matches = self.matches;
            *selected = self.selected;
        }
    }
}

/// Take a bounded slice of context in either direction. Avoid scanning an
/// entire line, including an arbitrarily long run of zero-width characters.
fn context(text: &str, cells: usize, before: bool) -> String {
    if cells == 0 || text.is_empty() {
        return String::new();
    }
    let take = |chars: &mut dyn Iterator<Item = char>| {
        let mut out = String::new();
        let mut width = 0;
        let mut used = 0;
        for ch in chars.take(cells * 4 + 8) {
            used += ch.len_utf8();
            let ch = if ch.is_whitespace() {
                ' '
            } else if safe_character(ch) {
                ch
            } else {
                continue;
            };
            width += markdown::char_display_width(ch);
            if width > cells || (width == cells && used < text.len()) {
                out.push('…');
                break;
            }
            out.push(ch);
        }
        out
    };
    if before {
        take(&mut text.chars().rev()).chars().rev().collect()
    } else {
        take(&mut text.chars())
    }
}

impl Hit<'_> {
    pub(super) fn line(&self, selected: bool, width: usize, theme: &Theme) -> Line<'static> {
        let marker = if selected { "›" } else { " " };
        let title = if width >= 28 {
            format!("{marker} {:>3} {:<7} ", self.index + 1, self.role)
        } else {
            format!("{marker} ")
        };
        let title = markdown::truncate_display(&title, width);
        let room = width.saturating_sub(Span::raw(&title).width());
        let matched = markdown::truncate_display(&self.text[self.range.clone()], room);
        let remaining = room.saturating_sub(Span::raw(&matched).width());
        let left = context(&self.text[..self.range.start], remaining / 2, true);
        let right = context(
            &self.text[self.range.end..],
            remaining.saturating_sub(Span::raw(&left).width()),
            false,
        );
        let style = if selected {
            Style::new().bg(theme.selection_bg).fg(theme.text)
        } else {
            Style::new().fg(theme.text)
        };
        let highlight = Style::new()
            .bg(theme.accent)
            .fg(theme.ink)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        Line::from(vec![
            Span::styled(title, style),
            Span::styled(left, style),
            Span::styled(matched, highlight),
            Span::styled(right, style),
        ])
    }
}

#[cfg(test)]
mod tests;
