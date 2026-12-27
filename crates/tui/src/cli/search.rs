//! Full-text CLI session search (`opencode-rs sessions --search <query>`).
//!
//! Mirrors the T24 desktop search rules for the terminal:
//!
//! * searches every top-level session (subagent child sessions are excluded)
//!   by title, transcript text, compaction summaries, tool-call names and
//!   arguments, and tool-result names and outputs;
//! * **not** searched: `system` prompt messages, hidden reasoning parts and
//!   `step_meta` telemetry (model ids, tokens, cost);
//! * literal, case-insensitive Unicode substring matching (no SQL `LIKE`, so
//!   `%`, `_` and `\` are ordinary characters); queries shorter than
//!   [`SEARCH_MIN_QUERY_CHARS`] return no hits; the query is trimmed and clamped
//!   to [`SEARCH_MAX_QUERY_CHARS`] characters;
//! * deterministic ranking: a title match always outranks a message/tool-only
//!   match; then more matches, then most recently updated, newest created, id;
//! * bounded: at most [`SEARCH_MAX_SESSIONS_SCANNED`] sessions, 20 000
//!   messages, 8 MB of part text and 16 000 characters of any single part are
//!   scanned per batch; hits carry up to two plain-text snippets of at most 160
//!   characters; match counts are capped at 999;
//! * `limit` defaults to [`SEARCH_DEFAULT_LIMIT`] and is clamped to
//!   `1..=SEARCH_MAX_LIMIT` (`--limit 0` still returns at most one hit).
//!
//! The global search includes both archive states. Project-scoped and
//! archived listings recheck their requested state at the transcript read.

use super::SessionSort;
use opencode_storage::recall::RecallRange;
use serde::Serialize;

use opencode_storage::repository::{
    RecordingSearch, SearchBudget, SessionRecord, SqliteRepository,
};

/// Shortest trimmed query (in Unicode scalar values) that runs a search.
pub const SEARCH_MIN_QUERY_CHARS: usize = 2;
/// Longest query considered; extra characters are ignored.
pub const SEARCH_MAX_QUERY_CHARS: usize = 200;
/// Default number of ranked session hits returned.
pub const SEARCH_DEFAULT_LIMIT: u32 = 50;
/// Upper bound for the requested result limit.
pub const SEARCH_MAX_LIMIT: u32 = 100;
/// Snippets returned per session hit.
pub const SEARCH_MAX_SNIPPETS: usize = 2;
/// Hard cap for one snippet, including any leading/trailing ellipsis.
pub const SEARCH_SNIPPET_MAX_CHARS: usize = 160;
/// Context characters kept before the first match in a snippet.
const SNIPPET_CONTEXT_BEFORE: usize = 44;
/// Context characters kept after the first match in a snippet.
const SNIPPET_CONTEXT_AFTER: usize = 90;
/// Longest match shown inside one snippet before it is shortened.
const SNIPPET_MAX_MATCH_CHARS: usize = 64;
/// Characters scanned in any single text part (tool args/output included).
const MAX_PART_SCAN_CHARS: usize = 16_000;
/// Maximum sessions loaded for one search.
pub const SEARCH_MAX_SESSIONS_SCANNED: usize = 500;
/// Maximum messages loaded for one search.
const MAX_MESSAGES_SCANNED: usize = 20_000;
/// Maximum part text bytes scanned for one search.
const MAX_TEXT_BYTES: usize = 8_000_000;
/// Match counts are capped at this value per hit and per source.
pub const SEARCH_MAX_MATCH_COUNT: u32 = 999;

/// Which part of a session produced a match/snippet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchSource {
    /// Session title.
    Title,
    /// Transcript text or compaction summary.
    Message,
    /// Tool-call name/arguments or tool-result name/output.
    Tool,
}

impl SearchSource {
    /// Stable wire key (`title` / `message` / `tool`).
    pub const fn as_str(self) -> &'static str {
        match self {
            SearchSource::Title => "title",
            SearchSource::Message => "message",
            SearchSource::Tool => "tool",
        }
    }
}

/// Plain-text match context for one occurrence of the query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchSnippet {
    /// Title, message text or tool content.
    pub source: SearchSource,
    /// Sanitized plain text: control characters and whitespace collapsed and
    /// the window capped at [`SEARCH_SNIPPET_MAX_CHARS`] characters.
    pub text: String,
}

/// One ranked session hit: the session fields flattened at the top level plus
/// transcript match information.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionSearchHit {
    /// Session metadata (id, parent_id, title, mode, model_id, workspace_path,
    /// created_at, updated_at).
    #[serde(flatten)]
    pub session: SessionRecord,
    /// Total non-overlapping matches across title, message and tool content
    /// (capped at [`SEARCH_MAX_MATCH_COUNT`]).
    pub match_count: u32,
    /// Matches in the title (capped).
    pub title_matches: u32,
    /// Matches in transcript text / compaction summaries (capped).
    pub message_matches: u32,
    /// Matches in tool calls/results (capped).
    pub tool_matches: u32,
    /// Up to [`SEARCH_MAX_SNIPPETS`] snippets, title first.
    pub snippets: Vec<SearchSnippet>,
    /// Ranking score consistent with the returned order.
    pub score: u32,
}

/// Trim a raw search query and clamp it to [`SEARCH_MAX_QUERY_CHARS`] chars.
pub fn normalize_query(raw: &str) -> String {
    raw.trim().chars().take(SEARCH_MAX_QUERY_CHARS).collect()
}

/// Resolve the requested search limit to `1..=SEARCH_MAX_LIMIT`.
pub fn clamp_limit(limit: Option<u32>) -> usize {
    let clamped = limit
        .unwrap_or(SEARCH_DEFAULT_LIMIT)
        .clamp(1, SEARCH_MAX_LIMIT);
    usize::try_from(clamped).unwrap_or(SEARCH_MAX_LIMIT as usize)
}

/// Ranking score for a hit: a title-match tier bonus, then the capped match
/// count, then the title match count as a tiebreaker.
pub fn rank_score(title_matches: u32, match_count: u32) -> u32 {
    let tier = if title_matches > 0 { 1_000_000 } else { 0 };
    tier + match_count.min(SEARCH_MAX_MATCH_COUNT) * 10 + title_matches.min(SEARCH_MAX_MATCH_COUNT)
}

/// Search `sessions` and their stored transcripts for `raw_query`.
///
/// Returns ranked hits, at most the resolved `limit`. A query shorter than
/// [`SEARCH_MIN_QUERY_CHARS`] (after trimming/clamping) yields an empty list.
pub fn search_sessions(
    repository: &SqliteRepository,
    sessions: &[SessionRecord],
    raw_query: &str,
    limit: Option<u32>,
) -> Result<Vec<SessionSearchHit>, String> {
    search_sessions_scoped(repository, sessions, raw_query, limit, Filters::default())
        .map(|page| page.hits)
}

pub(super) enum TranscriptLimit {
    Deferred,
    Partial,
}

#[derive(Default)]
pub(super) struct SearchPage {
    pub hits: Vec<SessionSearchHit>,
    pub matching_sessions: usize,
    pub scanned: usize,
    pub next_offset: Option<usize>,
    pub transcript_limit: Option<TranscriptLimit>,
}

pub(super) struct Filters<'a> {
    pub preview_allowed: Option<&'a dyn Fn(&str) -> bool>,
    pub archived: Option<bool>,
    pub range: RecallRange,
    pub sort: SessionSort,
    pub offset: usize,
    pub match_offset: usize,
    // Only a caller that offers continuation can withhold the last chat.
    pub defer_partial: bool,
}

impl Default for Filters<'_> {
    fn default() -> Self {
        Self {
            archived: None,
            preview_allowed: None,
            range: RecallRange::default(),
            sort: SessionSort::Relevance,
            offset: 0,
            match_offset: 0,
            defer_partial: false,
        }
    }
}

pub(super) fn search_sessions_scoped(
    repository: &SqliteRepository,
    sessions: &[SessionRecord],
    raw_query: &str,
    limit: Option<u32>,
    filters: Filters<'_>,
) -> Result<SearchPage, String> {
    let Filters {
        preview_allowed,
        archived,
        range,
        sort,
        offset,
        match_offset,
        defer_partial,
    } = filters;
    let query = normalize_query(raw_query);
    if query.chars().count() < SEARCH_MIN_QUERY_CHARS {
        return Ok(SearchPage::default());
    }
    let needle = Needle::new(&query);
    let limit = clamp_limit(limit);

    let mut candidates: Vec<&SessionRecord> = sessions
        .iter()
        .filter(|session| session.parent_id.is_none())
        .collect();
    candidates.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| right.created_at.cmp(&left.created_at))
            .then_with(|| left.id.cmp(&right.id))
    });

    let mut hits: Vec<SessionSearchHit> = Vec::new();
    const UNAVAILABLE: &str = "Could not search the saved conversations.";
    let archives = if archived.is_none() {
        repository.session_archives().map_err(|_| UNAVAILABLE)?
    } else {
        Default::default()
    };
    let mut budget = SearchBudget::new(MAX_MESSAGES_SCANNED, MAX_TEXT_BYTES, MAX_PART_SCAN_CHARS);
    // Count consumed candidates in order, including stale rows. Neither
    // relevance sorting nor the requested hit limit changes where to resume.
    let remaining = candidates.get(offset..).unwrap_or_default();
    let mut scanned = 0;
    let mut transcript_limit = None;
    for &session in remaining.iter().take(SEARCH_MAX_SESSIONS_SCANNED) {
        if budget.exhausted() {
            break;
        }
        scanned += 1;
        let expected_archive =
            archived.unwrap_or_else(|| archives.get(&session.id).copied().unwrap_or(false));
        let mut accumulator = SessionAccumulator::new(session);
        if range.contains(session.created_at) {
            accumulator.add_matches(
                SearchSource::Title,
                &session.title,
                &needle,
                preview_allowed,
            );
        }
        let current = repository
            .visit_search_fields(
                session,
                expected_archive,
                RecordingSearch::KindAndName.in_range(range),
                &mut budget,
                |field| {
                    let source = if field.tool {
                        SearchSource::Tool
                    } else {
                        SearchSource::Message
                    };
                    accumulator.add_matches(source, field.text, &needle, preview_allowed);
                },
            )
            .map_err(|_| UNAVAILABLE)?;
        // Skip stale title matches along with their transcript fields.
        if !current {
            continue;
        }
        if budget.exhausted() {
            // Storage cannot distinguish an exact fit from a truncated chat.
            // Retry with the full allowance before ranking even title hits.
            // Always consume the first chat so an oversized one cannot loop.
            if defer_partial && scanned > 1 {
                scanned -= 1;
                transcript_limit = Some(TranscriptLimit::Deferred);
                break;
            }
            transcript_limit = Some(TranscriptLimit::Partial);
        }
        if let Some(hit) = accumulator.finish() {
            hits.push(hit);
        }
    }

    // The candidate pass was newest first. A stable sort retains that
    // order for equal scores without changing the reported scores.
    if sort == SessionSort::Relevance {
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.score));
    }
    let matching_sessions = hits.len();
    // Skip only after ranking. The candidate offset still counts every
    // scanned chat, including those that did not match the query.
    let hits = hits.into_iter().skip(match_offset).take(limit).collect();
    Ok(SearchPage {
        hits,
        matching_sessions,
        scanned,
        next_offset: (scanned < remaining.len()).then(|| offset + scanned),
        transcript_limit,
    })
}

// ---------------------------------------------------------------------------
// Per-session accumulation
// ---------------------------------------------------------------------------

struct SessionAccumulator<'a> {
    session: &'a SessionRecord,
    title_matches: u32,
    message_matches: u32,
    tool_matches: u32,
    snippets: Vec<SearchSnippet>,
}

impl<'a> SessionAccumulator<'a> {
    fn new(session: &'a SessionRecord) -> Self {
        Self {
            session,
            title_matches: 0,
            message_matches: 0,
            tool_matches: 0,
            snippets: Vec::new(),
        }
    }

    fn add_matches(
        &mut self,
        source: SearchSource,
        text: &str,
        needle: &Needle,
        preview_allowed: Option<&dyn Fn(&str) -> bool>,
    ) {
        let ranges = find_ci_ranges(text, needle);
        if ranges.is_empty() {
            return;
        }
        let found = u32::try_from(ranges.len()).unwrap_or(u32::MAX);
        match source {
            SearchSource::Title => {
                self.title_matches = self.title_matches.saturating_add(found);
            }
            SearchSource::Message => {
                self.message_matches = self.message_matches.saturating_add(found);
            }
            SearchSource::Tool => {
                self.tool_matches = self.tool_matches.saturating_add(found);
            }
        }
        if self.snippets.len() >= SEARCH_MAX_SNIPPETS {
            return;
        }
        // A match can straddle either edge of a snippet. Redacting only the
        // rendered text would expose the fragment on the visible side.
        if preview_allowed.is_some_and(|allowed| !safe_preview(source, text, allowed)) {
            // An ordinary snippet is never empty. Keep the slot occupied
            // without copying private text into the search results.
            self.snippets.push(SearchSnippet {
                source,
                text: String::new(),
            });
            return;
        }
        let Some(text) = build_snippet(text, &ranges) else {
            return;
        };
        if self
            .snippets
            .iter()
            .any(|existing| existing.source == source && existing.text == text)
        {
            return;
        }
        self.snippets.push(SearchSnippet { source, text });
    }

    fn finish(self) -> Option<SessionSearchHit> {
        let title_matches = self.title_matches.min(SEARCH_MAX_MATCH_COUNT);
        let message_matches = self.message_matches.min(SEARCH_MAX_MATCH_COUNT);
        let tool_matches = self.tool_matches.min(SEARCH_MAX_MATCH_COUNT);
        let total = title_matches
            .saturating_add(message_matches)
            .saturating_add(tool_matches);
        if total == 0 {
            return None;
        }
        let match_count = total.min(SEARCH_MAX_MATCH_COUNT);
        let score = rank_score(title_matches, match_count);
        Some(SessionSearchHit {
            session: self.session.clone(),
            match_count,
            title_matches,
            message_matches,
            tool_matches,
            snippets: self.snippets,
            score,
        })
    }
}

// ---------------------------------------------------------------------------
// Transcript text extraction
// ---------------------------------------------------------------------------

/// Borrow the first `max_chars` characters of `text`.
fn truncate_to_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((byte_index, _)) => &text[..byte_index],
        None => text,
    }
}

// ---------------------------------------------------------------------------
// Case-insensitive literal matching
// ---------------------------------------------------------------------------

/// Lowercased query characters (Unicode-aware; `ß` → `ss`, `É` → `é`, …).
struct Needle {
    lower: Vec<char>,
}

impl Needle {
    fn new(query: &str) -> Self {
        Self {
            lower: query
                .chars()
                .flat_map(|character| character.to_lowercase())
                .collect(),
        }
    }
}

/// Non-overlapping literal, case-insensitive occurrences of `needle` in
/// `text`, as half-open **character index** ranges in the original `text`.
fn find_ci_ranges(text: &str, needle: &Needle) -> Vec<(usize, usize)> {
    if needle.lower.is_empty() || text.is_empty() {
        return Vec::new();
    }
    if text.is_ascii() && needle.lower.iter().all(|character| character.is_ascii()) {
        let needle_str: String = needle.lower.iter().collect();
        let lowered = text.to_ascii_lowercase();
        let mut ranges = Vec::new();
        let mut from = 0usize;
        while let Some(offset) = lowered[from..].find(&needle_str) {
            let start = from + offset;
            let end = start + needle_str.len();
            ranges.push((start, end));
            from = end;
        }
        return ranges;
    }

    let mut lowered: Vec<char> = Vec::with_capacity(text.len());
    let mut map: Vec<usize> = Vec::with_capacity(text.len());
    let mut original_chars = 0usize;
    for (index, character) in text.chars().enumerate() {
        original_chars += 1;
        for folded in character.to_lowercase() {
            lowered.push(folded);
            map.push(index);
        }
    }
    let needle_len = needle.lower.len();
    let mut ranges = Vec::new();
    let mut index = 0usize;
    while index + needle_len <= lowered.len() {
        if lowered[index..index + needle_len] == needle.lower[..] {
            let start = map[index];
            let end = map
                .get(index + needle_len)
                .copied()
                .unwrap_or(original_chars);
            ranges.push((start, end));
            index += needle_len;
        } else {
            index += 1;
        }
    }
    ranges
}

// ---------------------------------------------------------------------------
// Snippet construction
// ---------------------------------------------------------------------------

fn safe_preview(source: SearchSource, text: &str, allowed: &dyn Fn(&str) -> bool) -> bool {
    // Storage supplies bounded transcript fields. At the exact limit there
    // may be a tail beyond the scan, so a complete check is impossible.
    if source != SearchSource::Title && text.chars().nth(MAX_PART_SCAN_CHARS - 1).is_some() {
        return false;
    }
    if !allowed(text) {
        return false;
    }
    let collapsed = sanitize_snippet_text(text);
    collapsed == text || allowed(&collapsed)
}

/// Build one sanitized plain-text snippet around the first match in `text`.
fn build_snippet(text: &str, ranges: &[(usize, usize)]) -> Option<String> {
    let (start, end) = *ranges.first()?;
    if start >= end {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let total = chars.len();
    let start = start.min(total);
    let end = end.min(total);
    if start >= end {
        return None;
    }
    let shown_end = end.min(start.saturating_add(SNIPPET_MAX_MATCH_CHARS));
    let match_truncated = end > shown_end;
    let mut window_start = start.saturating_sub(SNIPPET_CONTEXT_BEFORE);
    let mut window_end = if match_truncated {
        shown_end
    } else {
        shown_end.saturating_add(SNIPPET_CONTEXT_AFTER).min(total)
    };
    let prefix = window_start > 0;
    let suffix = window_end < total || match_truncated;
    loop {
        let length = (window_end - window_start) + usize::from(prefix) + usize::from(suffix);
        if length <= SEARCH_SNIPPET_MAX_CHARS {
            break;
        }
        if window_end > shown_end {
            window_end -= 1;
        } else if window_start < start {
            window_start += 1;
        } else {
            break;
        }
    }
    let mut raw = String::new();
    if prefix {
        raw.push('…');
    }
    raw.extend(&chars[window_start..window_end]);
    if suffix {
        raw.push('…');
    }
    let plain = sanitize_snippet_text(&raw);
    let plain = truncate_to_chars(&plain, SEARCH_SNIPPET_MAX_CHARS).to_owned();
    if plain.trim().is_empty() {
        return None;
    }
    Some(plain)
}

/// Collapse whitespace/control characters into single spaces and trim.
fn sanitize_snippet_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for character in raw.chars() {
        if character.is_control() || character.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(character);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_storage::repository::NewSession;

    #[test]
    fn search_scopes_recheck_archive_transitions_after_listing() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = db
            .create_session(&NewSession::new("workspace", "model").with_title("match"))
            .unwrap();
        let listed = [row.clone()];
        let hits = |archived| {
            search_sessions_scoped(
                &db,
                &listed,
                "match",
                None,
                Filters {
                    archived,
                    ..Filters::default()
                },
            )
            .unwrap()
            .hits
            .len()
        };
        assert_eq!((hits(Some(false)), hits(Some(true)), hits(None)), (1, 0, 1));
        db.set_session_archived(row.id, true).unwrap();
        assert_eq!((hits(Some(false)), hits(Some(true)), hits(None)), (0, 1, 1));
        db.set_session_archived(row.id, false).unwrap();
        assert_eq!((hits(Some(false)), hits(Some(true)), hits(None)), (1, 0, 1));
        db.update_session_title(row.id, "replaced").unwrap();
        assert_eq!((hits(Some(false)), hits(Some(true)), hits(None)), (0, 0, 0));
    }
}
