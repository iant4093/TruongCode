//! Literal search stays inside the current, visible transcript. Do not
//! consult older Mini pages, the draft, tool payloads or provider state.
use std::{
    borrow::Cow,
    hash::{BuildHasher, RandomState},
    ops::Range,
};

pub(super) mod timeline;
pub(super) mod timeline_rows;

use super::{
    app::EditorField,
    clipboard::selection::Passage,
    display::TranscriptDisplay,
    markdown, mini, render,
    state::{AppState, Overlay, TranscriptEntry},
    theme::Theme,
};
use ratatui::{
    layout::Size,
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
pub(super) struct Pattern {
    query: Vec<char>,
    fallback: Vec<usize>,
}

impl Pattern {
    pub(super) fn new(query: &str) -> Self {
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
        self.ranges(text).next()
    }

    // Reset after a complete hit so repeated text produces disjoint
    // occurrences. Retain counts, not an allocation per occurrence.
    pub(super) fn ranges<'a>(&'a self, text: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        let mut len = 0;
        text.char_indices().filter_map(move |(byte, ch)| {
            if self.query.is_empty() {
                return None;
            }
            let c = fold(ch);
            while len != 0 && self.query[len] != c {
                len = self.fallback[len - 1];
            }
            if self.query[len] != c {
                return None;
            }
            len += 1;
            if len == self.query.len() {
                let end = byte + ch.len_utf8();
                let start = text[..end].char_indices().rev().nth(len - 1)?.0;
                len = 0;
                return Some(start..end);
            }
            None
        })
    }
}

pub(super) struct Hit<'a> {
    pub index: usize,
    pub count: usize,
    role: &'static str,
    text: Cow<'a, str>,
    range: Range<usize>,
}

fn entry_text<'a>(
    state: &'a AppState,
    index: usize,
    prompts_only: bool,
    width: usize,
    hidden: Option<&std::collections::HashSet<uuid::Uuid>>,
) -> Option<(&'static str, Cow<'a, str>)> {
    Some(match state.transcript.get(index)? {
        TranscriptEntry::User { text }
            if prompts_only
                && (opencode_core::agent::contains_background_result(text)
                    || state.media_history.contains(index)
                    || state
                        .timeline_menu()
                        .is_some_and(|menu| !menu.allowed.contains(&index))) =>
        {
            return None
        }
        TranscriptEntry::User { .. }
            if prompts_only
                && state.timeline_menu().is_some()
                && state.partial_prompts.contains(&index) =>
        {
            ("You", Cow::Borrowed("Multipart or unavailable prompt"))
        }
        TranscriptEntry::User { text }
            if opencode_core::agent::starts_with_background_result(text) =>
        {
            let report = render::background_report::for_view(state, text);
            ("Report", Cow::Owned(report.label))
        }
        TranscriptEntry::User { text } if state.prompt_folded(index) => {
            if !prompts_only {
                return None;
            }
            ("You", Cow::Owned(state.folded_prompt_label(text.len())))
        }
        TranscriptEntry::User { text } => ("You", markdown::search_text(text, true)),
        _ if prompts_only => return None,
        TranscriptEntry::Assistant { message_id, text }
            if !hidden.is_some_and(|set| set.contains(message_id)) =>
        {
            ("Reply", render::search_reply(state, index, text, width))
        }
        TranscriptEntry::Compaction { summary } if !state.summary_folded(index) => {
            let shown = render::search_body(state, summary, width, Some(index));
            ("Summary", shown)
        }
        _ => return None,
    })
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
        .filter_map(|(index, _)| {
            let (role, text) = entry_text(state, index, prompts_only, width, hidden.as_ref())?;
            if text.trim().is_empty() {
                return None;
            }
            let range = pattern.first(&text)?;
            let count = if prompts_only || range.is_empty() {
                1
            } else {
                1 + pattern.ranges(&text[range.end..]).count()
            };
            Some(Hit {
                count,
                index,
                role,
                text,
                range,
            })
        })
        .collect()
}

/// Only arm a jumped-to occurrence after its new context is visible.
/// The stamp is local to this picker and never retains the search text.
#[derive(Default)]
pub(super) struct Page {
    salt: RandomState,
    shown: Option<(Size, u64)>,
}

impl std::fmt::Debug for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Page")
    }
}

impl Page {
    fn stamp(&self, state: &AppState, hit: &Hit<'_>, occurrence: usize) -> Option<u64> {
        let Overlay::Navigation {
            owner,
            prompts_only,
            query,
            filter_rejected: false,
            ..
        } = &state.overlay
        else {
            return None;
        };
        if *owner != (state.session_id, state.transcript_epoch) || !state.prompt_available() {
            return None;
        }
        let id = match state.transcript.get(hit.index)? {
            TranscriptEntry::Assistant { message_id, .. } => Some(message_id),
            _ => state.prompt_rows.get(&hit.index),
        };
        Some(self.salt.hash_one((
            owner,
            prompts_only,
            query,
            id,
            hit.index,
            hit.count,
            hit.role,
            hit.text.as_ref(),
            occurrence,
        )))
    }

    pub(super) fn reset(&mut self) {
        self.shown = None;
    }
}

impl AppState {
    pub(super) fn page_navigation(&mut self, key: crossterm::event::KeyEvent) -> bool {
        use crossterm::event::KeyCode::{End, Home, PageDown, PageUp};
        if !matches!(key.code, Home | End | PageUp | PageDown) {
            return false;
        }
        let Overlay::Navigation {
            owner,
            counts,
            selected,
            occurrence,
            ..
        } = &self.overlay
        else {
            return false;
        };
        if *owner != (self.session_id, self.transcript_epoch)
            || counts
                .get(*selected)
                .is_none_or(|count| occurrence >= count)
        {
            return true;
        }
        // Find walks literal occurrences. Timeline counts each prompt once.
        let current = counts[..*selected].iter().sum::<usize>() + *occurrence;
        if let Some(next) = super::input::picker_jump(key, current, counts.iter().sum()) {
            self.navigation_page.get_or_insert_with(Default::default);
            self.move_overlay_selection(next as isize - current as isize);
        }
        true
    }

    pub(super) fn awaiting_navigation_page(&self) -> bool {
        matches!(&self.overlay, Overlay::Navigation { filter_rejected: false, timeline, .. } if timeline.as_ref().is_none_or(|menu|menu.review.is_none()))
            && self
                .navigation_page
                .as_ref()
                .is_some_and(|page| page.shown.is_none())
    }

    pub(super) fn invalidate_navigation_page(&mut self) {
        self.find_ask = None;
        if let Some(page) = &mut self.navigation_page {
            page.reset();
            if let Some(menu) = self.timeline_menu_mut() {
                menu.invalidate_rows();
            }
        }
    }

    pub(super) fn check_navigation_screen(&mut self, size: Size) {
        if self.find_ask.as_ref().is_some_and(|ask| ask.size != size) {
            self.find_ask = None;
        }
        if self
            .navigation_page
            .as_ref()
            .and_then(|page| page.shown)
            .is_some_and(|(screen, _)| screen != size)
        {
            self.invalidate_navigation_page();
        }
    }

    pub(super) fn navigation_page_matches(&self, hit: &Hit<'_>, occurrence: usize) -> bool {
        self.navigation_page.as_ref().is_none_or(|page| {
            page.shown
                .is_some_and(|(_, stamp)| page.stamp(self, hit, occurrence) == Some(stamp))
        })
    }
}

/// Separate from the optional Enter/Tab page guard. This receipt must
/// always exist for Ctrl+B, even for a default single-hit Find. Retain
/// neither query nor excerpt while browsing.
pub(super) struct Ask {
    page: Page,
    stamp: u64,
    size: Size,
    width: usize,
    view: TranscriptDisplay,
    history: std::sync::Weak<()>,
    pub field: Option<EditorField>,
}

impl std::fmt::Debug for Ask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ask")
    }
}

impl Ask {
    pub(super) fn passage(&self, state: &AppState) -> Option<Passage> {
        if !state.may_ask_found()
            || self.view != state.view
            || self.width != state.transcript_width
            || !self.history.ptr_eq(&state.composer.history_revision())
        {
            return None;
        }
        let preview = Preview::new(state, self.width)?;
        let selected = &preview.selection;
        if !matches!(&state.overlay,
            Overlay::Navigation { matches, counts, selected: index, occurrence, .. }
            if *matches == selected.matches && *counts == selected.counts
                && *index == selected.selected && *occurrence == selected.occurrence)
            || preview.ask_stamp(state, &self.page)? != self.stamp
        {
            return None;
        }
        let hit = preview.current?;
        if !state.navigation_page_matches(&hit, selected.occurrence) {
            return None;
        }
        hit.passage(state)
    }
}

pub(super) struct Selection {
    pub matches: Vec<usize>,
    pub selected: usize,
    pub counts: Vec<usize>,
    pub occurrence: usize,
    pub timeline_painted: bool,
    pub rows: Option<Box<timeline_rows::Rows>>,
    ask: Option<Box<Ask>>,
    shown: Option<(Size, u64)>,
}

impl Selection {
    pub(super) fn new(hits: &[Hit<'_>], previous: Option<usize>) -> Self {
        let (matches, counts): (Vec<_>, Vec<_>) =
            hits.iter().map(|hit| (hit.index, hit.count)).unzip();
        let selected = previous
            .and_then(|index| matches.iter().position(|&i| i == index))
            .unwrap_or(0);
        Self {
            matches,
            counts,
            selected,
            occurrence: 0,
            timeline_painted: false,
            rows: None,
            ask: None,
            shown: None,
        }
    }

    pub(super) fn mark_page(&mut self, state: &AppState, hit: Option<&Hit<'_>>, size: Size) {
        if let (Some(page), Some(hit)) = (&state.navigation_page, hit) {
            self.shown = page
                .stamp(state, hit, self.occurrence)
                .map(|stamp| (size, stamp));
        }
    }

    pub(super) fn apply(self, state: &mut AppState) {
        state.find_ask = self.ask;
        if let Some(page) = &mut state.navigation_page {
            page.shown = self.shown;
        }
        if let Overlay::Navigation {
            matches,
            selected,
            counts,
            occurrence,
            ..
        } = &mut state.overlay
        {
            *matches = self.matches;
            *selected = self.selected;
            *counts = self.counts;
            *occurrence = self.occurrence;
        }
        if let Some(menu) = state.timeline_menu_mut() {
            menu.pointer.bind(self.rows);
        }
        if self.timeline_painted {
            state.paint_timeline_row();
        }
    }
}

impl Hit<'_> {
    fn choose(&mut self, query: &str, ordinal: usize) -> Option<()> {
        if ordinal != 0 {
            self.range = Pattern::new(query).ranges(&self.text).nth(ordinal)?;
        }
        Some(())
    }
}

pub(super) fn active(state: &AppState) -> bool {
    matches!(&state.overlay, Overlay::Navigation{owner,prompts_only:false,query,filter_rejected:false,..}
        if *owner==(state.session_id,state.transcript_epoch)
        && !query.trim().is_empty() && state.prompt_available())
}

pub(super) struct Preview<'a> {
    pub selection: Selection,
    pub current: Option<Hit<'a>>,
    pub position: usize,
    pub total: usize,
    pub query: &'a str,
}

impl<'a> Preview<'a> {
    fn ask_stamp(&self, state: &AppState, page: &Page) -> Option<u64> {
        let hit = self.current.as_ref()?;
        let saved = state
            .prompt_rows
            .get(&hit.index)
            .and_then(|id| state.prompt_times.get(id));
        Some(page.salt.hash_one((
            page.stamp(state, hit, self.selection.occurrence)?,
            saved,
            self.position,
            self.total,
            state.mini_replay,
            state.followups.revision(),
        )))
    }

    pub(super) fn mark_ask(&mut self, state: &AppState, width: usize, size: Size) {
        let page = Page::default();
        if let Some(stamp) = self.ask_stamp(state, &page) {
            self.selection.ask = Some(Box::new(Ask {
                page,
                stamp,
                size,
                width,
                view: state.view,
                history: state.composer.history_revision(),
                field: None,
            }));
        }
    }

    pub(super) fn new(state: &'a AppState, width: usize) -> Option<Self> {
        let Overlay::Navigation {
            query,
            selected,
            matches,
            occurrence,
            ..
        } = &state.overlay
        else {
            return None;
        };
        if !active(state) {
            return None;
        }
        let mut hits = search(state, false, query, width);
        let previous = matches.get(*selected).copied();
        let mut selection = Selection::new(&hits, previous);
        if previous.is_some_and(|index| {
            hits.get(selection.selected)
                .is_some_and(|hit| hit.index == index && hit.count > *occurrence)
        }) {
            selection.occurrence = *occurrence;
        }
        let total = selection.counts.iter().sum::<usize>();
        let position = if total == 0 {
            0
        } else {
            1 + selection.occurrence + selection.counts[..selection.selected].iter().sum::<usize>()
        };
        let current = if hits.is_empty() {
            None
        } else {
            let mut hit = hits.swap_remove(selection.selected);
            hit.choose(query, selection.occurrence)?;
            Some(hit)
        };
        Some(Self {
            selection,
            current,
            total,
            position,
            query,
        })
    }
}

mod paint;
pub(super) use paint::Focus;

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
    pub(super) fn passage(&self, state: &AppState) -> Option<Passage> {
        if self.count != 1 || !matches!(self.role, "You" | "Reply") {
            return None;
        }
        Passage::found(
            state,
            self.index,
            &self.text,
            self.text.get(self.range.clone())?,
        )
    }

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
