//! T24 — full-text session search across titles and stored transcripts.
//!
//! The Search sessions view used to filter only the titles returned by
//! `get_home_overview`. This module searches **every top-level session across
//! every visible project** (the same project set as Home/Search: existing
//! workspace directories plus the active one) by:
//!
//! * the session title;
//! * plain transcript text parts (`user` / `assistant` / `tool` roles);
//! * compaction summaries;
//! * tool-call names and arguments, and tool-result names and output.
//!
//! Deliberately **not** searched: `system` prompt messages, hidden reasoning
//! parts, and `step_meta` telemetry (model ids, token counts, cost). Those are
//! runtime/config data, not transcript text, and are never copied into a hit
//! or snippet. Subagent child sessions (`parent_id != null`) are excluded so
//! the list matches Home/Search; their transcripts stay reachable from the
//! parent thread. Search includes both archive states for the desktop's
//! Show archived filter. Recheck each candidate against the selected state.
//!
//! Matching is a literal, case-insensitive substring test (Unicode-aware
//! lowercasing; no SQL `LIKE`, so `%`, `_` and `\` are ordinary characters).
//! Queries shorter than [`SEARCH_MIN_QUERY_CHARS`] return no hits; a query is
//! trimmed and clamped to [`SEARCH_MAX_QUERY_CHARS`] characters, and `limit`
//! defaults to [`SEARCH_DEFAULT_LIMIT`] and is clamped to `1..=SEARCH_MAX_LIMIT`.
//!
//! Ranking is deterministic: any title match ranks above message/tool-only
//! matches; within a tier, higher match counts come first, then most recently
//! updated, then newest created, then id. [`SessionSearchHit::score`] encodes
//! that ordering (`1_000_000` title bonus + `10 * match_count` +
//! `title_matches`).
//!
//! # Bounding
//!
//! The storage query returns only bounded searchable fields and skips media
//! data, reasoning and provider replay. Scan newest-session-first under explicit
//! budgets: at most [`SEARCH_MAX_SESSIONS_SCANNED`] sessions, at most
//! [`SEARCH_MAX_MESSAGES_SCANNED`] messages, at most [`SEARCH_MAX_TEXT_BYTES`]
//! of part text, and at most [`SEARCH_MAX_PART_SCAN_CHARS`] characters of any
//! single text part. Match counts are capped at [`SEARCH_MAX_MATCH_COUNT`].
//! A hit carries up to [`SEARCH_MAX_SNIPPETS`] plain-text snippets of at most
//! [`SEARCH_SNIPPET_MAX_CHARS`] characters, each with UTF-16 highlight ranges
//! (the units JavaScript `String.prototype.slice` uses) computed on the
//! sanitized plain text.

use opencode_storage::recall::RecallRange;
use opencode_storage::repository::{
    RecordingSearch, SearchBudget, SessionRecord, SqliteRepository,
};
use serde::{Deserialize, Serialize};

use crate::dto::HomeSessionDto;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

mod paging;

const UNAVAILABLE: &str = "Could not search the saved conversations.";
const STOPPED: &str = "The search changed. Try again.";
const BUSY: &str = "Too many searches are running. Try again.";
const RECENT_CONSUMERS: usize = 64;

/// Generation of a single mounted Search view. Never derive this from the
/// workspace or the query: both are shared by unrelated consumers.
#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchRequest {
    pub(crate) consumer: Uuid,
    pub(crate) sequence: u64,
}

#[derive(Default)]
struct Signal {
    cancelled: AtomicBool,
    notify: Notify,
}

impl Signal {
    fn stop(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.notify.notify_one();
    }
}

struct Consumer {
    window: String,
    id: Uuid,
    latest: u64,
    running: Option<(u64, Weak<Signal>)>,
}

/// Keep active work bounded independently of Tokio's blocking pool. A small
/// history also rejects delayed starts, including a cancel arriving first.
pub(crate) struct SearchGate {
    consumers: Mutex<VecDeque<Consumer>>,
    admitted: Arc<Semaphore>,
    workers: Arc<Semaphore>,
    #[cfg(test)]
    pub(crate) before_delivery: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Default for SearchGate {
    fn default() -> Self {
        Self {
            consumers: Mutex::default(),
            admitted: Arc::new(Semaphore::new(24)),
            workers: Arc::new(Semaphore::new(2)),
            #[cfg(test)]
            before_delivery: Mutex::default(),
        }
    }
}

impl SearchGate {
    fn update(
        &self,
        window: &str,
        request: SearchRequest,
        start: Option<&Arc<Signal>>,
    ) -> Result<(), String> {
        let SearchRequest { consumer, sequence } = request;
        if consumer.is_nil() || !(1..=9_007_199_254_740_991).contains(&sequence) {
            return Err("Invalid search request.".into());
        }
        let mut entries = self.consumers.lock().map_err(|_| UNAVAILABLE)?;
        let index = entries
            .iter()
            .position(|entry| entry.window == window && entry.id == consumer);
        let mut entry = match index {
            Some(i) => entries.remove(i).ok_or(UNAVAILABLE)?,
            None => {
                if entries.len() >= RECENT_CONSUMERS {
                    let obsolete = entries
                        .iter()
                        .position(|entry| {
                            entry
                                .running
                                .as_ref()
                                .is_none_or(|(_, weak)| weak.strong_count() == 0)
                        })
                        .ok_or(BUSY)?;
                    entries.remove(obsolete);
                }
                Consumer {
                    window: window.to_owned(),
                    id: consumer,
                    latest: 0,
                    running: None,
                }
            }
        };
        if start.is_some() && sequence <= entry.latest {
            entries.push_back(entry);
            return Err(STOPPED.into());
        }
        if let Some((prior, weak)) = &entry.running {
            if start.is_some() || *prior == sequence {
                if let Some(signal) = weak.upgrade() {
                    signal.stop();
                }
                entry.running = None;
            }
        }
        entry.latest = entry.latest.max(sequence);
        if let Some(signal) = start {
            entry.running = Some((sequence, Arc::downgrade(signal)));
        }
        entries.push_back(entry);
        Ok(())
    }

    pub(crate) fn cancel(&self, window: &str, request: SearchRequest) -> Result<(), String> {
        self.update(window, request, None)
    }

    pub(crate) fn start(
        &self,
        request: Option<(&str, SearchRequest)>,
    ) -> Result<SearchTask, String> {
        let slot = self
            .admitted
            .clone()
            .try_acquire_owned()
            .map_err(|_| BUSY)?;
        let signal = Arc::new(Signal::default());
        if let Some((window, request)) = request {
            self.update(window, request, Some(&signal))?;
        }
        Ok(SearchTask {
            signal,
            workers: self.workers.clone(),
            _slot: slot,
        })
    }
}

pub(crate) struct SearchTask {
    signal: Arc<Signal>,
    workers: Arc<Semaphore>,
    _slot: OwnedSemaphorePermit,
}

impl Drop for SearchTask {
    fn drop(&mut self) {
        self.signal.stop();
    }
}

fn check(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Acquire) {
        return Err(STOPPED.into());
    }
    Ok(())
}

impl SearchTask {
    /// For async-only operations. The signal retains a notification when
    /// cancellation arrives before this task starts waiting.
    pub(crate) async fn cancelled(&self) {
        if self.check().is_ok() {
            self.signal.notify.notified().await;
        }
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        check(&self.signal.cancelled)
    }

    pub(crate) async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&AtomicBool) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        self.check()?;
        let worker = tokio::select! {
            _ = self.signal.notify.notified() => return Err(STOPPED.into()),
            result = self.workers.clone().acquire_owned() => result.map_err(|_| UNAVAILABLE)?,
        };
        let signal = self.signal.clone();
        // The permit lives until the closure exits even if the invoking
        // future is dropped. SQLite visitors only read an atomic flag.
        tokio::task::spawn_blocking(move || {
            let _worker = worker;
            check(&signal.cancelled)?;
            work(&signal.cancelled)
        })
        .await
        .map_err(|_| UNAVAILABLE)?
    }
}

const INVALID_FILTERS: &str = "Check the session filters and try again.";
const LOCAL_IDS: usize = 500;
const EXTENDED_IDS: usize = 8_192;

#[derive(Default, Clone, Copy)]
struct SearchCriteria {
    range: RecallRange,
    updated_first: bool,
}

impl SearchCriteria {
    fn read(value: &serde_json::Value) -> Result<Self, &'static str> {
        let fields = value
            .as_object()
            .filter(|obj| obj.len() == 3)
            .ok_or(INVALID_FILTERS)?;
        let date = |key: &str| match fields.get(key) {
            Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(raw)) if raw.len() == 10 => Ok(Some(raw.as_str())),
            _ => Err(INVALID_FILTERS),
        };
        let range = opencode_tui::runtime::session_date_range(date("since")?, date("until")?)
            .map_err(|_| INVALID_FILTERS)?;
        let updated_first = match fields.get("sort").and_then(|v| v.as_str()) {
            Some("updated") => true,
            Some("relevance") => false,
            _ => return Err(INVALID_FILTERS),
        };
        Ok(Self {
            range,
            updated_first,
        })
    }
}

/// Local preferences can only narrow the primary sessions admitted by the
/// host. SQLite archive choices and project membership are checked separately.
pub(crate) struct SearchVisibility {
    cursor: Option<paging::Cursor>,
    criteria: SearchCriteria,
    archived: BTreeSet<Uuid>,
    hidden: BTreeSet<Uuid>,
    pinned: BTreeSet<Uuid>,
    omitted: BTreeSet<Uuid>,
    show_archived: bool,
    show_hidden: bool,
}

impl SearchVisibility {
    /// An explicit null, a misspelled field, or an oversized exclusion list
    /// must never be interpreted as a request for unfiltered legacy results.
    pub(crate) fn read(
        body: &tauri::ipc::InvokeBody,
        bound: bool,
    ) -> Result<Option<Self>, &'static str> {
        let tauri::ipc::InvokeBody::Json(serde_json::Value::Object(fields)) = body else {
            return Err(INVALID_FILTERS);
        };
        if fields.keys().any(|key| {
            !matches!(
                key.as_str(),
                "query" | "limit" | "workspace" | "request" | "visibility"
            )
        }) {
            return Err(INVALID_FILTERS);
        }
        let Some(raw) = fields.get("visibility") else {
            return Ok(None);
        };
        let filter = raw
            .as_object()
            .filter(|obj| {
                bound
                    && obj.len()
                        == 6 + usize::from(obj.contains_key("criteria"))
                            + usize::from(obj.contains_key("cursor"))
            })
            .ok_or(INVALID_FILTERS)?;
        let ids = |name: &str, max: usize| {
            let list = filter
                .get(name)
                .and_then(|v| v.as_array())
                .filter(|v| v.len() <= max)
                .ok_or(INVALID_FILTERS)?;
            let mut ids = BTreeSet::new();
            for value in list {
                let raw = value
                    .as_str()
                    .filter(|raw| raw.len() == 36)
                    .ok_or(INVALID_FILTERS)?;
                let id = Uuid::parse_str(raw).map_err(|_| INVALID_FILTERS)?;
                if id.is_nil() || id.to_string() != raw || !ids.insert(id) {
                    return Err(INVALID_FILTERS);
                }
            }
            Ok(ids)
        };
        let flag = |name: &str| {
            filter
                .get(name)
                .and_then(|v| v.as_bool())
                .ok_or(INVALID_FILTERS)
        };
        Ok(Some(Self {
            cursor: filter.get("cursor").map(paging::Cursor::read).transpose()?,
            criteria: filter
                .get("criteria")
                .map(SearchCriteria::read)
                .transpose()?
                .unwrap_or_default(),
            archived: ids("archived", EXTENDED_IDS)?,
            hidden: ids("hidden", LOCAL_IDS)?,
            pinned: ids("pinned", LOCAL_IDS)?,
            omitted: ids("omitted", EXTENDED_IDS)?,
            show_archived: flag("showArchived")?,
            show_hidden: flag("showHidden")?,
        }))
    }

    fn select(
        self,
        ranked: Vec<SessionSearchHit>,
        archives: &BTreeMap<Uuid, bool>,
        limit: usize,
        page: paging::Page,
        scanned: usize,
        partial: bool,
    ) -> Result<SearchReply, String> {
        let mut archived_count = 0;
        let mut hidden_count = 0;
        let mut hits = Vec::new();
        for hit in ranked {
            let id = hit.session.id;
            // A pending local archive and an archive recorded by another
            // client both hide the chat until the preferences synchronize.
            let archived = self.archived.contains(&id) || archives.get(&id) == Some(&true);
            let hidden = self.hidden.contains(&id);
            archived_count += usize::from(archived);
            hidden_count += usize::from(hidden);
            if (!archived || self.show_archived) && (!hidden || self.show_hidden) {
                hits.push(VisibleSearchHit { hit, archived });
            }
        }
        // A stable partition preserves the host's complete relevance order.
        hits.sort_by_key(|row| !self.pinned.contains(&row.hit.session.id));
        let next = page.select(&mut hits, limit, scanned)?;
        Ok(SearchReply::Filtered {
            hits,
            archived_count,
            hidden_count,
            next,
            partial: partial.then_some(true),
        })
    }
}

#[derive(Debug, Serialize)]
pub struct VisibleSearchHit {
    #[serde(flatten)]
    hit: SessionSearchHit,
    archived: bool,
}

/// Existing consumers receive the original plain hit array. Filtered
/// responses expose only counts for sessions hidden by the chosen filters.
/// Optional continuations only identify the next group of visible matches
/// or the next range of candidates. They never include a hidden chat ID.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum SearchReply {
    Legacy(Vec<SessionSearchHit>),
    Filtered {
        hits: Vec<VisibleSearchHit>,
        archived_count: usize,
        hidden_count: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        next: Option<paging::Continuation>,
        /// A single large conversation consumed a whole scan budget.
        #[serde(skip_serializing_if = "Option::is_none")]
        partial: Option<bool>,
    },
}

pub(crate) struct SearchScan {
    pub(crate) visibility: Option<SearchVisibility>,
    pub(crate) query: String,
    pub(crate) workspace: Option<String>,
    pub(crate) limit: Option<u32>,
    pub(crate) reserved: Option<Uuid>,
    #[cfg(test)]
    pub(crate) before_delivery: Option<Box<dyn FnOnce() + Send>>,
}

impl SearchScan {
    /// Apply Home's visible project rule to stored locations, including
    /// projects with only child sessions. Never stat a caller-provided path.
    pub(crate) fn run(
        self,
        runtime: &opencode_tui::runtime::Runtime,
        cancelled: &AtomicBool,
    ) -> Result<SearchReply, String> {
        const MISSING: &str = "This project is no longer available.";
        let repository = &runtime.repository;
        let scope = self.workspace.as_deref();
        let current = &runtime.workspace_key;
        let criteria = self
            .visibility
            .as_ref()
            .map(|v| v.criteria)
            .unwrap_or_default();
        let rows = repository
            .search_session_rows_in_range(scope, None, criteria.range, cancelled)
            .map_err(|_| UNAVAILABLE)?;
        check(cancelled)?;
        let mut candidates = Vec::new();
        let mut projects = BTreeMap::new();
        let mut archives = BTreeMap::new();
        for (session, archived) in rows {
            check(cancelled)?;
            if self.reserved == Some(session.id) {
                continue;
            }
            let visible = projects
                .entry(session.workspace_path.clone())
                .or_insert_with_key(|path| path == current || std::path::Path::new(path).is_dir());
            let omitted = self
                .visibility
                .as_ref()
                .is_some_and(|policy| policy.omitted.contains(&session.id));
            if *visible && session.parent_id.is_none() && !omitted {
                if let Some(archived) = archived {
                    archives.insert(session.id, archived);
                }
                candidates.push(session);
            }
        }
        // An empty date window does not imply a missing project. Recheck
        // stored membership before using a path, even for a no-match page.
        if let Some(path) = scope.filter(|path| *path != current) {
            if criteria.range != RecallRange::default() && !projects.contains_key(path) {
                let registered = repository
                    .search_session_rows(scope, None, cancelled)
                    .map_err(|_| UNAVAILABLE)?;
                check(cancelled)?;
                if let Some((stored, _)) = registered
                    .into_iter()
                    .find(|(row, _)| self.reserved != Some(row.id))
                {
                    let exists = std::path::Path::new(&stored.workspace_path).is_dir();
                    projects.insert(stored.workspace_path, exists);
                }
            }
            if projects.get(path) != Some(&true) {
                return Err(MISSING.into());
            }
        }
        let limit = clamp_limit(self.limit);
        let ordered = newest_first(&candidates);
        let page = self
            .visibility
            .as_ref()
            .map(|policy| {
                paging::Page::new(
                    policy,
                    &self.query,
                    runtime,
                    scope,
                    &ordered,
                    &archives,
                    cancelled,
                )
            })
            .transpose()?;
        let offset = page.as_ref().map_or(0, paging::Page::offset);
        let Batch {
            mut hits,
            scanned,
            partial,
        } = search_candidates(
            repository,
            ordered.get(offset..).ok_or(STOPPED)?,
            &archives,
            &self.query,
            page.is_none().then_some(limit),
            criteria,
            cancelled,
        )?;
        #[cfg(test)]
        if let Some(pause) = self.before_delivery {
            pause();
        }
        check(cancelled)?;
        // A different client can move, archive or replace rows during a
        // bounded scan. Recheck together, including explicit unarchives.
        let ids = hits.iter().map(|hit| hit.session.id).collect::<Vec<_>>();
        let fresh = repository
            .search_session_rows(scope, Some(&ids), cancelled)
            .map_err(|_| UNAVAILABLE)?;
        check(cancelled)?;
        if let Some((path, _)) = scope.and_then(|path| projects.get_key_value(path)) {
            if path != current && !std::path::Path::new(path).is_dir() {
                return Err(MISSING.into());
            }
        }
        let mut verified = BTreeMap::new();
        projects.clear();
        for (row, archived) in fresh {
            check(cancelled)?;
            if archived == archives.get(&row.id).copied()
                && *projects
                    .entry(row.workspace_path.clone())
                    .or_insert_with_key(|path| {
                        path == current || std::path::Path::new(path).is_dir()
                    })
            {
                verified.insert(row.id, HomeSessionDto::from(&row));
            }
        }
        hits.retain(|hit| verified.get(&hit.session.id) == Some(&hit.session));
        check(cancelled)?;
        match (self.visibility, page) {
            (Some(policy), Some(page)) => {
                policy.select(hits, &archives, limit, page, scanned, partial)
            }
            (None, None) => Ok(SearchReply::Legacy(hits)),
            _ => Err(STOPPED.into()),
        }
    }
}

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
pub const SEARCH_SNIPPET_CONTEXT_BEFORE: usize = 44;
/// Context characters kept after the first match in a snippet.
pub const SEARCH_SNIPPET_CONTEXT_AFTER: usize = 90;
/// Longest match shown inside one snippet before it is shortened.
pub const SEARCH_SNIPPET_MAX_MATCH_CHARS: usize = 64;
/// Characters scanned in any single text part (tool args/output included).
pub const SEARCH_MAX_PART_SCAN_CHARS: usize = 16_000;
/// Maximum sessions loaded for one search (newest updated first).
pub const SEARCH_MAX_SESSIONS_SCANNED: usize = 500;
/// Maximum messages loaded for one search (newest sessions first).
pub const SEARCH_MAX_MESSAGES_SCANNED: usize = 20_000;
/// Maximum part text bytes scanned for one search.
pub const SEARCH_MAX_TEXT_BYTES: usize = 8_000_000;
/// Match counts are capped at this value per hit and per source.
pub const SEARCH_MAX_MATCH_COUNT: u32 = 999;

/// Which part of a session produced a match or snippet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

/// One highlighted span inside a snippet `text`.
///
/// `start` / `end` are half-open **UTF-16 code-unit** offsets, exactly what
/// JavaScript `text.slice(start, end)` expects, and always lie on character
/// boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHighlight {
    /// Inclusive start (UTF-16 code units).
    pub start: u32,
    /// Exclusive end (UTF-16 code units).
    pub end: u32,
}

/// Plain-text match context for one occurrence (or a few) of the query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSearchSnippet {
    /// Title, message text or tool content.
    pub source: SearchSource,
    /// Only ordinary user or assistant text can be targeted in the timeline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<uuid::Uuid>,
    /// Sanitized plain text: markdown markers and control characters removed,
    /// whitespace collapsed, capped at [`SEARCH_SNIPPET_MAX_CHARS`].
    pub text: String,
    /// Query highlights inside `text` (UTF-16 offsets, ascending, disjoint).
    pub highlights: Vec<SearchHighlight>,
}

/// One ranked session hit: the session metadata Home/Search already use plus
/// transcript match information. Serialized flat (`#[serde(flatten)]`), so the
/// JSON has every `HomeSession` field at the top level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSearchHit {
    /// Session metadata needed to render and open the row from any project.
    #[serde(flatten)]
    pub session: HomeSessionDto,
    /// Total non-overlapping matches across title, message and tool content
    /// (capped at [`SEARCH_MAX_MATCH_COUNT`]).
    pub match_count: u32,
    /// Matches in the title (capped).
    pub title_matches: u32,
    /// Matches in transcript text / compaction summaries (capped).
    pub message_matches: u32,
    /// Matches in tool calls/results (capped).
    pub tool_matches: u32,
    /// Up to [`SEARCH_MAX_SNIPPETS`] best snippets, title first.
    pub snippets: Vec<SessionSearchSnippet>,
    /// Ranking score consistent with the returned order.
    pub score: u32,
}

/// Trim a raw search query and clamp it to [`SEARCH_MAX_QUERY_CHARS`] chars.
pub fn normalize_query(raw: &str) -> String {
    raw.trim().chars().take(SEARCH_MAX_QUERY_CHARS).collect()
}

/// Resolve the requested limit: default [`SEARCH_DEFAULT_LIMIT`], clamped to
/// `1..=SEARCH_MAX_LIMIT` (`Some(0)` still returns at most one hit).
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

/// Search `sessions` (top-level only, already filtered to visible projects)
/// and their stored transcripts for `raw_query`.
///
/// Returns ranked [`SessionSearchHit`] rows, at most the resolved `limit`.
/// Archived sessions are included for the optional Show archived view.
pub fn search_sessions(
    repository: &SqliteRepository,
    sessions: &[SessionRecord],
    raw_query: &str,
    limit: Option<u32>,
) -> Result<Vec<SessionSearchHit>, String> {
    let query = normalize_query(raw_query);
    if query.chars().count() < SEARCH_MIN_QUERY_CHARS {
        return Ok(Vec::new());
    }
    let archives = repository.session_archives().map_err(|_| UNAVAILABLE)?;
    search_candidates(
        repository,
        &newest_first(sessions),
        &archives,
        &query,
        Some(clamp_limit(limit)),
        SearchCriteria::default(),
        &AtomicBool::new(false),
    )
    .map(|batch| batch.hits)
}

fn newest_first(sessions: &[SessionRecord]) -> Vec<&SessionRecord> {
    // Newest sessions first so the scan budgets favour recent threads; ties
    // are deterministic. Child (subagent) sessions are never searched.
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
    candidates
}

#[derive(Default)]
struct Batch {
    hits: Vec<SessionSearchHit>,
    scanned: usize,
    partial: bool,
}

fn search_candidates(
    repository: &SqliteRepository,
    candidates: &[&SessionRecord],
    archives: &BTreeMap<Uuid, bool>,
    query: &str,
    legacy_limit: Option<usize>,
    criteria: SearchCriteria,
    cancelled: &AtomicBool,
) -> Result<Batch, String> {
    check(cancelled)?;
    if query.chars().count() < SEARCH_MIN_QUERY_CHARS {
        return Ok(Batch::default());
    }
    let needle = Needle::new(query);
    let limit = legacy_limit.unwrap_or(SEARCH_MAX_SESSIONS_SCANNED);
    let mut scanned = 0;
    let mut partial = false;
    let mut hits: Vec<SessionSearchHit> = Vec::new();
    let mut budget = SearchBudget::new(
        SEARCH_MAX_MESSAGES_SCANNED,
        SEARCH_MAX_TEXT_BYTES,
        SEARCH_MAX_PART_SCAN_CHARS,
    );
    for &session in candidates.iter().take(SEARCH_MAX_SESSIONS_SCANNED) {
        check(cancelled)?;
        if budget.exhausted() {
            break;
        }
        let expected_archive = archives.get(&session.id).copied().unwrap_or(false);
        let mut accumulator = SessionAccumulator::new(session);
        if criteria.range.contains(session.created_at) {
            accumulator.add_matches(SearchSource::Title, &session.title, &needle, None);
        }
        let current = repository
            .visit_search_fields_cancellable(
                session,
                expected_archive,
                RecordingSearch::FileName.in_range(criteria.range),
                &mut budget,
                cancelled,
                |field| {
                    let source = if field.tool {
                        SearchSource::Tool
                    } else {
                        SearchSource::Message
                    };
                    accumulator.add_matches(source, field.text, &needle, field.message_id);
                },
            )
            .map_err(|_| UNAVAILABLE)?;
        // A chat that used the remainder of a partly spent budget might
        // fit in full at the start of the next batch. Defer its title and
        // transcript together. The first chat must always make progress.
        if legacy_limit.is_none() && current && budget.exhausted() {
            if scanned != 0 {
                break;
            }
            partial = true;
        }
        scanned += 1;
        // Skip stale title matches along with their transcript fields.
        if !current {
            continue;
        }
        if let Some(hit) = accumulator.finish() {
            hits.push(hit);
        }
    }

    check(cancelled)?;
    if criteria.updated_first {
        // Candidate order already sorts by activity. Visibility will still
        // partition pins and filter archives before the final page limit.
        hits.truncate(limit);
    } else {
        rank_and_truncate(&mut hits, limit);
    }
    Ok(Batch {
        hits,
        scanned,
        partial,
    })
}

fn rank_and_truncate(hits: &mut Vec<SessionSearchHit>, limit: usize) {
    hits.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| right.session.updated_at.cmp(&left.session.updated_at))
            .then_with(|| right.session.created_at.cmp(&left.session.created_at))
            .then_with(|| left.session.id.cmp(&right.session.id))
    });
    hits.truncate(limit);
}

// ---------------------------------------------------------------------------
// Per-session accumulation
// ---------------------------------------------------------------------------

struct SessionAccumulator<'a> {
    session: &'a SessionRecord,
    title_matches: u32,
    message_matches: u32,
    tool_matches: u32,
    snippets: Vec<SessionSearchSnippet>,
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

    /// Count every non-overlapping occurrence in `text` and, while there is
    /// snippet budget left, keep the first match's plain-text context.
    fn add_matches(
        &mut self,
        source: SearchSource,
        text: &str,
        needle: &Needle,
        message_id: Option<uuid::Uuid>,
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
        let Some(snippet) = build_snippet(source, text, &ranges, needle, message_id) else {
            return;
        };
        if self
            .snippets
            .iter()
            .any(|existing| existing.source == snippet.source && existing.text == snippet.text)
        {
            return;
        }
        self.snippets.push(snippet);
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
            session: HomeSessionDto::from(self.session),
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

    /// First `max_chars` lowered characters (used when a very long match is
    /// shortened inside a snippet and its highlight has to be recomputed on
    /// what remains visible).
    fn truncated(&self, max_chars: usize) -> Self {
        Self {
            lower: self.lower.iter().take(max_chars).copied().collect(),
        }
    }
}

/// Non-overlapping literal, case-insensitive occurrences of `needle` in
/// `text`, as half-open **character index** ranges in the original `text`.
fn find_ci_ranges(text: &str, needle: &Needle) -> Vec<(usize, usize)> {
    if needle.lower.is_empty() || text.is_empty() {
        return Vec::new();
    }
    // Fast path: ASCII text + ASCII needle (byte offsets == char offsets).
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

    // Unicode path: fold with a map from lowered char index to original char
    // index so highlights point back at the real text (and expansions such as
    // `ß` → `ss` cover the whole original character).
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

/// Build one plain-text snippet around the first match in `text`.
fn build_snippet(
    source: SearchSource,
    text: &str,
    ranges: &[(usize, usize)],
    needle: &Needle,
    message_id: Option<uuid::Uuid>,
) -> Option<SessionSearchSnippet> {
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
    // Never show more than the match display budget; long matches are cut and
    // get no after-context (everything after the cut is still match text).
    let shown_end = end.min(start.saturating_add(SEARCH_SNIPPET_MAX_MATCH_CHARS));
    let match_truncated = end > shown_end;
    let mut window_start = start.saturating_sub(SEARCH_SNIPPET_CONTEXT_BEFORE);
    let mut window_end = if match_truncated {
        shown_end
    } else {
        shown_end
            .saturating_add(SEARCH_SNIPPET_CONTEXT_AFTER)
            .min(total)
    };
    let prefix = window_start > 0;
    let suffix = window_end < total || match_truncated;
    // Shrink tail context first, then leading context, so the whole snippet
    // (ellipses included) fits SEARCH_SNIPPET_MAX_CHARS. The match itself is
    // at most SEARCH_SNIPPET_MAX_MATCH_CHARS so this always terminates.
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
    // With the window shrunk to the match, this is at most 66 chars; guard the
    // hard cap anyway so a future constant change cannot break the promise.
    let plain = sanitize_snippet_text(&raw);
    let plain = truncate_to_chars(&plain, SEARCH_SNIPPET_MAX_CHARS).to_owned();
    if plain.trim().is_empty() {
        return None;
    }
    // Highlights are recomputed on the sanitized snippet (markdown markers and
    // whitespace may have changed inside the original match), so they always
    // point at what the user actually sees. When a long match was shortened,
    // re-find the visible prefix of the query so the cut match is still marked.
    let mut ranges = find_ci_ranges(&plain, needle);
    if ranges.is_empty() && match_truncated {
        ranges = find_ci_ranges(&plain, &needle.truncated(SEARCH_SNIPPET_MAX_MATCH_CHARS));
    }
    let highlights = ranges
        .into_iter()
        .map(|(range_start, range_end)| SearchHighlight {
            start: utf16_offset(&plain, range_start),
            end: utf16_offset(&plain, range_end),
        })
        .collect();
    Some(SessionSearchSnippet {
        source,
        message_id,
        text: plain,
        highlights,
    })
}

/// UTF-16 code-unit offset of a character index (what JS `String.slice` uses).
fn utf16_offset(text: &str, char_index: usize) -> u32 {
    let units: usize = text
        .chars()
        .take(char_index)
        .map(|character| character.len_utf16())
        .sum();
    u32::try_from(units).unwrap_or(u32::MAX)
}

/// Turn raw markdown/control text into a single-line plain-text snippet:
/// fenced-code lines and heading/quote/list markers are dropped, inline
/// markdown markers (backticks, `**`, `__`, `~~`) are removed, control and
/// zero-width characters are stripped and all whitespace is collapsed to one
/// space.
fn sanitize_snippet_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.split('\n') {
        let line = strip_markdown_line(line);
        let line = strip_inline_markdown(&line);
        for character in line.chars() {
            if character.is_control() || is_zero_width(character) {
                if character.is_whitespace() {
                    push_space(&mut out);
                }
                continue;
            }
            if character.is_whitespace() {
                push_space(&mut out);
            } else {
                out.push(character);
            }
        }
        push_space(&mut out);
    }
    out.trim().to_owned()
}

fn push_space(out: &mut String) {
    if !out.is_empty() && !out.ends_with(' ') {
        out.push(' ');
    }
}

fn is_zero_width(character: char) -> bool {
    matches!(
        character,
        '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}'
    )
}

/// Strip block-level markdown decoration from one line: fenced-code lines,
/// ATX heading markers, blockquote and bullet/list prefixes.
fn strip_markdown_line(line: &str) -> String {
    let trimmed = line.trim_start();
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        // Fence opener/closer (plus any info string) is markup, not content.
        return String::new();
    }
    let mut content = trimmed;
    let hashes = content.len() - content.trim_start_matches('#').len();
    if hashes > 0 && hashes <= 6 {
        let rest = &content[hashes..];
        if rest.is_empty() || rest.starts_with(' ') {
            content = rest.trim_start();
        }
    }
    loop {
        let before = content;
        if let Some(rest) = content.strip_prefix("> ") {
            content = rest.trim_start();
        } else if let Some(rest) = content
            .strip_prefix("- ")
            .or_else(|| content.strip_prefix("* "))
            .or_else(|| content.strip_prefix("+ "))
        {
            content = rest;
        }
        if content == before {
            break;
        }
    }
    content.to_owned()
}

/// Remove inline markdown delimiters while keeping their text: backticks are
/// dropped and doubled emphasis/strikethrough markers (`**`, `__`, `~~`) are
/// removed; single underscores/asterisks (code, math) are kept.
fn strip_inline_markdown(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '`' => {}
            '*' | '_' | '~' => {
                if chars.peek() == Some(&character) {
                    chars.next();
                } else {
                    out.push(character);
                }
            }
            _ => out.push(character),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::{Message, MessagePart, Role};
    use opencode_storage::repository::NewSession;
    use uuid::Uuid;

    const WORKSPACE_A: &str = "/work/aurora";
    const WORKSPACE_B: &str = "/work/tc-work";

    fn session(repository: &SqliteRepository, workspace: &str, title: &str) -> SessionRecord {
        repository
            .create_session(&NewSession::new(workspace, "test-model").with_title(title))
            .expect("create session")
    }

    fn append(
        repository: &SqliteRepository,
        session_id: Uuid,
        role: Role,
        parts: Vec<MessagePart>,
    ) {
        let message = Message::new(session_id, role, parts, 1_700_000_000_000);
        repository.append_message(&message).expect("append message");
    }

    fn run_search(
        repository: &SqliteRepository,
        query: &str,
        limit: Option<u32>,
    ) -> Vec<SessionSearchHit> {
        let sessions = repository.list_sessions().expect("list sessions");
        search_sessions(repository, &sessions, query, limit).expect("search")
    }

    fn snippet_at(text: &str, highlight: &SearchHighlight) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        let start = usize::try_from(highlight.start).expect("start fits");
        let end = usize::try_from(highlight.end).expect("end fits");
        String::from_utf16(&units[start..end]).expect("highlight lies on char boundaries")
    }

    #[test]
    fn title_matches_return_title_snippet_and_rank_first() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let message_only = session(&repository, WORKSPACE_A, "Unrelated heading");
        append(
            &repository,
            message_only.id,
            Role::User,
            vec![MessagePart::text("please run the deploy notes")],
        );
        let title_hit = session(&repository, WORKSPACE_B, "Composer deploy checklist");

        let hits = run_search(&repository, "composer", None);
        assert_eq!(hits.len(), 1, "title match alone is a hit");
        let hit = &hits[0];
        assert_eq!(hit.session.id, title_hit.id);
        assert_eq!(hit.title_matches, 1);
        assert_eq!(hit.match_count, 1);
        assert_eq!(hit.snippets[0].source, SearchSource::Title);
        assert_eq!(hit.snippets[0].text, "Composer deploy checklist");
        assert_eq!(hit.snippets[0].highlights.len(), 1);
        assert_eq!(
            snippet_at(&hit.snippets[0].text, &hit.snippets[0].highlights[0]),
            "Composer"
        );
        assert!(hit.score >= 1_000_000);
    }

    #[test]
    fn only_visible_text_snippets_identify_a_timeline_message() {
        let db = SqliteRepository::open_in_memory().expect("open repo");
        let chat = session(&db, WORKSPACE_A, "Release plan");
        let ask = Message::new(
            chat.id,
            Role::User,
            vec![
                MessagePart::text("Check the package"),
                MessagePart::document("application/pdf", "contents", Some("manual.pdf".into())),
                MessagePart::image("image/png", "contents", Some("picture.png".into())),
            ],
            10,
        );
        let reply = Message::new(
            chat.id,
            Role::Assistant,
            vec![
                MessagePart::reasoning("hidden notes", None),
                MessagePart::text("Package checked"),
                MessagePart::tool_call("call", "read", serde_json::json!({"path":"readme.md"})),
            ],
            20,
        );
        db.append_message(&ask).expect("prompt");
        db.append_message(&reply).expect("reply");
        append(
            &db,
            chat.id,
            Role::User,
            vec![MessagePart::compaction("Older summary", ask.id)],
        );
        append(
            &db,
            chat.id,
            Role::Tool,
            vec![MessagePart::text("Execution details")],
        );
        let hits = run_search(&db, "package", None);
        let snippets = &hits[0].snippets;
        assert_eq!(snippets.len(), 2);
        for (row, expected) in snippets.iter().zip([ask.id, reply.id]) {
            assert_eq!(row.message_id, Some(expected));
            let wire = serde_json::to_value(row).expect("wire");
            assert_eq!(wire["message_id"], expected.to_string());
        }
        for other in [
            "release",
            "manual",
            "picture",
            "summary",
            "readme",
            "execution",
        ] {
            let found = run_search(&db, other, None);
            let snippet = &found[0].snippets[0];
            assert_eq!(snippet.message_id, None, "{other}");
            let wire = serde_json::to_value(snippet).expect("wire");
            assert!(wire.get("message_id").is_none());
            let legacy: SessionSearchSnippet = serde_json::from_value(wire).expect("legacy");
            assert_eq!(&legacy, snippet);
        }
        for private in ["hidden", "contents"] {
            assert!(run_search(&db, private, None).is_empty());
        }
    }

    #[test]
    fn message_text_matches_are_case_insensitive_with_context_snippets() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let target = session(&repository, WORKSPACE_A, "Deploy notes");
        let filler = "x".repeat(120);
        append(
            &repository,
            target.id,
            Role::User,
            vec![MessagePart::text(format!(
                "{filler} The COMPOSER needs a retry policy. {filler}"
            ))],
        );
        append(
            &repository,
            target.id,
            Role::Assistant,
            vec![MessagePart::text(
                "Second composer mention stays in the count.",
            )],
        );

        let hits = run_search(&repository, "  composer  ", None);
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];
        assert_eq!(hit.title_matches, 0);
        assert_eq!(
            hit.message_matches, 2,
            "case-insensitive, all occurrences counted"
        );
        assert_eq!(hit.match_count, 2);
        assert_eq!(hit.snippets.len(), 2);
        assert_eq!(hit.snippets[0].source, SearchSource::Message);
        assert_eq!(hit.snippets[1].source, SearchSource::Message);
        let first = &hit.snippets[0];
        assert!(
            first.text.starts_with('…'),
            "leading context truncated: {}",
            first.text
        );
        assert!(
            first.text.ends_with('…'),
            "trailing context truncated: {}",
            first.text
        );
        assert!(first.text.contains("The COMPOSER needs"));
        assert!(first.text.chars().count() <= SEARCH_SNIPPET_MAX_CHARS);
        assert_eq!(first.highlights.len(), 1);
        assert_eq!(snippet_at(&first.text, &first.highlights[0]), "COMPOSER");
        assert_eq!(
            hit.snippets[1].text,
            "Second composer mention stays in the count."
        );
        assert_eq!(
            snippet_at(&hit.snippets[1].text, &hit.snippets[1].highlights[0]),
            "composer"
        );
    }

    #[test]
    fn title_plus_message_match_returns_both_sources_and_counts() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let target = session(&repository, WORKSPACE_A, "Fix composer layout");
        append(
            &repository,
            target.id,
            Role::User,
            vec![MessagePart::text("The composer toolbar overflows.")],
        );

        let hits = run_search(&repository, "composer", None);
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];
        assert_eq!(
            (hit.title_matches, hit.message_matches, hit.tool_matches),
            (1, 1, 0)
        );
        assert_eq!(hit.match_count, 2);
        assert_eq!(hit.snippets.len(), 2);
        assert_eq!(hit.snippets[0].source, SearchSource::Title);
        assert_eq!(hit.snippets[1].source, SearchSource::Message);
    }

    #[test]
    fn tool_call_names_arguments_and_results_are_searchable_as_tool_content() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let tool_hit = session(&repository, WORKSPACE_A, "Investigate build");
        append(
            &repository,
            tool_hit.id,
            Role::Assistant,
            vec![MessagePart::tool_call(
                "call-1",
                "read",
                serde_json::json!({"path": "src/cache-invalidator.ts", "line": 12}),
            )],
        );
        append(
            &repository,
            tool_hit.id,
            Role::Tool,
            vec![MessagePart::tool_result(
                "call-1",
                "read",
                "export const cacheInvalidator = 1;",
                false,
                false,
            )],
        );

        let call_hits = run_search(&repository, "cache-invalidator.ts", None);
        assert_eq!(call_hits.len(), 1);
        assert_eq!(call_hits[0].tool_matches, 1);
        assert_eq!(call_hits[0].snippets[0].source, SearchSource::Tool);
        assert!(call_hits[0].snippets[0]
            .text
            .contains("src/cache-invalidator.ts"));
        assert_eq!(
            snippet_at(
                &call_hits[0].snippets[0].text,
                &call_hits[0].snippets[0].highlights[0]
            ),
            "cache-invalidator.ts"
        );

        let output_hits = run_search(&repository, "CACHEINVALIDATOR", None);
        assert_eq!(output_hits.len(), 1);
        assert_eq!(output_hits[0].tool_matches, 1);
        assert_eq!(output_hits[0].snippets[0].source, SearchSource::Tool);
        assert!(output_hits[0].snippets[0].text.contains("cacheInvalidator"));
    }

    #[test]
    fn system_prompts_reasoning_and_step_metadata_are_never_searched() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let target = session(&repository, WORKSPACE_A, "Tool turn");
        // Config-ish system prompt text must never match or leak into snippets.
        append(
            &repository,
            target.id,
            Role::System,
            vec![MessagePart::text(
                "SECRET_PROMPT_TOKEN composer-system-only",
            )],
        );
        append(
            &repository,
            target.id,
            Role::Assistant,
            vec![
                MessagePart::reasoning("composer private chain of thought", None),
                MessagePart::step_meta("composer-secret-model", 10, 20, 0, 0, 0.25),
            ],
        );
        append(
            &repository,
            target.id,
            Role::User,
            vec![MessagePart::text("visible composer request")],
        );

        let hits = run_search(&repository, "composer", None);
        assert_eq!(hits.len(), 1, "only the visible user text matches");
        let hit = &hits[0];
        assert_eq!(hit.match_count, 1);
        assert_eq!(hit.snippets.len(), 1);
        assert_eq!(hit.snippets[0].text, "visible composer request");
        assert!(!hit.snippets[0].text.contains("SECRET_PROMPT_TOKEN"));
        assert!(!hit.snippets[0].text.contains("chain of thought"));
        assert!(!hit.snippets[0].text.contains("composer-secret-model"));

        assert!(run_search(&repository, "SECRET_PROMPT_TOKEN", None).is_empty());
        assert!(run_search(&repository, "chain of thought", None).is_empty());
        assert!(run_search(&repository, "composer-secret-model", None).is_empty());
    }

    #[test]
    fn percent_underscore_and_backslash_are_literal_characters() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let target = session(&repository, WORKSPACE_A, "Literal characters");
        append(
            &repository,
            target.id,
            Role::User,
            vec![MessagePart::text(
                "Progress is 100% done; foo_bar and C:\\temp\\path stay literal; one hundred x is not a match.",
            )],
        );

        let percent = run_search(&repository, "0%", None);
        assert_eq!(percent.len(), 1);
        assert_eq!(percent[0].match_count, 1);
        assert_eq!(
            snippet_at(
                &percent[0].snippets[0].text,
                &percent[0].snippets[0].highlights[0]
            ),
            "0%"
        );
        // `%` is a one-char query → below the minimum, no search runs.
        assert!(run_search(&repository, "%", None).is_empty());

        let underscore = run_search(&repository, "_b", None);
        assert_eq!(underscore.len(), 1);
        assert_eq!(underscore[0].match_count, 1);
        assert!(run_search(&repository, "100x", None).is_empty());

        let backslash = run_search(&repository, "\\temp\\", None);
        assert_eq!(backslash.len(), 1);
        assert_eq!(backslash[0].match_count, 1);
        assert!(run_search(&repository, "temp path", None).is_empty());
    }

    #[test]
    fn short_queries_return_nothing_and_long_queries_are_clamped() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let long_title = "x".repeat(200);
        let target = session(&repository, WORKSPACE_A, &long_title);
        append(
            &repository,
            target.id,
            Role::User,
            vec![MessagePart::text("composer")],
        );

        assert!(run_search(&repository, "", None).is_empty());
        assert!(run_search(&repository, "   \n\t ", None).is_empty());
        assert!(run_search(&repository, "c", None).is_empty());
        assert!(run_search(&repository, "  c  ", None).is_empty());
        assert_eq!(
            run_search(&repository, "co", None).len(),
            1,
            "two chars is enough"
        );
        assert_eq!(run_search(&repository, "COMPOSER", None).len(), 1);

        // 250 x's: clamped to 200, which matches the 200-char title; the whole
        // 250-char query would not.
        let long_query = "x".repeat(250);
        let hits = run_search(&repository, &long_query, None);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title_matches, 1);
        assert_eq!(hits[0].match_count, 1);
    }

    #[test]
    fn limits_are_clamped_and_default_to_fifty() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        for index in 0..60 {
            let record = session(
                &repository,
                WORKSPACE_A,
                &format!("composer thread {index}"),
            );
            append(
                &repository,
                record.id,
                Role::User,
                vec![MessagePart::text("composer")],
            );
        }

        assert_eq!(clamp_limit(None), 50);
        assert_eq!(clamp_limit(Some(0)), 1);
        assert_eq!(clamp_limit(Some(1)), 1);
        assert_eq!(clamp_limit(Some(100)), 100);
        assert_eq!(clamp_limit(Some(1_000)), 100);

        assert_eq!(run_search(&repository, "composer", None).len(), 50);
        assert_eq!(run_search(&repository, "composer", Some(0)).len(), 1);
        assert_eq!(run_search(&repository, "composer", Some(3)).len(), 3);
        assert_eq!(run_search(&repository, "composer", Some(500)).len(), 60);
    }

    #[test]
    fn ranking_prefers_title_then_match_count_then_recent_updates() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");

        // Message-only, one match, oldest.
        let message_only = session(&repository, WORKSPACE_A, "Release notes");
        append(
            &repository,
            message_only.id,
            Role::User,
            vec![MessagePart::text("composer once")],
        );
        std::thread::sleep(std::time::Duration::from_millis(3));

        // Message-only, three matches, newest overall.
        let many_messages = session(&repository, WORKSPACE_B, "Another thread");
        append(
            &repository,
            many_messages.id,
            Role::User,
            vec![MessagePart::text("composer composer composer")],
        );
        std::thread::sleep(std::time::Duration::from_millis(3));

        // Title match with a single match, middle timestamp: title boost wins
        // over the higher message count.
        let title_hit = session(&repository, WORKSPACE_A, "Composer checklist");

        // Title match with two matches (title + message) and the newest time.
        std::thread::sleep(std::time::Duration::from_millis(3));
        let best = session(&repository, WORKSPACE_B, "Composer rollout");
        append(
            &repository,
            best.id,
            Role::User,
            vec![MessagePart::text("the composer rollout plan")],
        );

        let hits = run_search(&repository, "composer", None);
        let ids: Vec<Uuid> = hits.iter().map(|hit| hit.session.id).collect();
        assert_eq!(
            ids,
            vec![best.id, title_hit.id, many_messages.id, message_only.id],
            "title tier first, then more matches, then newest"
        );
        let scores: Vec<u32> = hits.iter().map(|hit| hit.score).collect();
        assert!(scores.windows(2).all(|pair| pair[0] >= pair[1]));
        assert!(hits[0].score > 1_000_000);
        assert!(hits[2].score < 1_000_000);
        assert_eq!((hits[2].message_matches, hits[2].match_count), (3, 3));
    }

    #[test]
    fn ranking_is_deterministic_for_equal_scores_and_timestamps() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let mut ids = Vec::new();
        for _ in 0..4 {
            let record = session(&repository, WORKSPACE_A, "composer tie");
            append(
                &repository,
                record.id,
                Role::User,
                vec![MessagePart::text("composer")],
            );
            ids.push(record.id);
        }
        let db = repository;
        let mut sessions = db.list_sessions().expect("list");
        let mut first = search_sessions(&db, &sessions, "composer", None).expect("search");
        let mut second = search_sessions(&db, &sessions, "composer", None).expect("search");
        // A fabricated timestamp is not the owner selected in SQLite.
        for session in &mut sessions {
            session.updated_at = 1_700_000_000_000;
            session.created_at = 1_700_000_000_000;
        }
        assert!(search_sessions(&db, &sessions, "composer", None)
            .unwrap()
            .is_empty());

        // Tie the actual hit timestamps after the owner-checked reads, so
        // the same ranking function must resolve both incoming orders by id.
        second.reverse();
        for hit in first.iter_mut().chain(&mut second) {
            hit.session.updated_at = 1_700_000_000_000;
            hit.session.created_at = 1_700_000_000_000;
        }
        rank_and_truncate(&mut first, SEARCH_DEFAULT_LIMIT as usize);
        rank_and_truncate(&mut second, SEARCH_DEFAULT_LIMIT as usize);
        let first_ids: Vec<Uuid> = first.iter().map(|hit| hit.session.id).collect();
        let second_ids: Vec<Uuid> = second.iter().map(|hit| hit.session.id).collect();
        assert_eq!(first_ids, second_ids);
        let mut expected = ids;
        expected.sort();
        assert_eq!(first_ids, expected, "id ascending breaks complete ties");
    }

    #[test]
    fn multi_project_hits_carry_workspace_metadata() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let a = session(&repository, WORKSPACE_A, "Aurora thread");
        append(
            &repository,
            a.id,
            Role::User,
            vec![MessagePart::text("needle in aurora")],
        );
        let b = session(&repository, WORKSPACE_B, "TC work thread");
        append(
            &repository,
            b.id,
            Role::User,
            vec![MessagePart::text("needle in tc-work")],
        );

        let hits = run_search(&repository, "needle", None);
        assert_eq!(hits.len(), 2);
        let workspaces: Vec<&str> = hits
            .iter()
            .map(|hit| hit.session.workspace_path.as_str())
            .collect();
        assert!(workspaces.contains(&WORKSPACE_A));
        assert!(workspaces.contains(&WORKSPACE_B));
        for hit in &hits {
            assert_eq!(hit.session.parent_id, None);
            assert_eq!(hit.session.model_id, "test-model");
            assert_eq!(hit.session.mode, opencode_core::AgentMode::Build);
        }
    }

    #[test]
    fn subagent_child_sessions_are_excluded_even_when_their_text_matches() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let parent = session(&repository, WORKSPACE_A, "Parent thread");
        let child = repository
            .create_session(
                &NewSession::new(WORKSPACE_A, "test-model")
                    .with_title("Child composer delegation")
                    .with_parent_id(parent.id),
            )
            .expect("create child");
        append(
            &repository,
            child.id,
            Role::User,
            vec![MessagePart::text("composer in the child transcript")],
        );
        append(
            &repository,
            parent.id,
            Role::User,
            vec![MessagePart::text("composer in the parent transcript")],
        );

        let hits = run_search(&repository, "composer", None);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session.id, parent.id);
        assert_eq!(hits[0].match_count, 1, "child matches are not counted");

        // A child-only match returns nothing at all.
        let only_child = session(&repository, WORKSPACE_A, "Other parent");
        let child_two = repository
            .create_session(
                &NewSession::new(WORKSPACE_A, "test-model")
                    .with_title("Grandchild")
                    .with_parent_id(only_child.id),
            )
            .expect("create second child");
        append(
            &repository,
            child_two.id,
            Role::User,
            vec![MessagePart::text("unique-child-only-token")],
        );
        assert!(run_search(&repository, "unique-child-only-token", None).is_empty());
    }

    #[test]
    fn search_is_archive_agnostic_and_returns_every_matching_session() {
        // Archive/pin state is a frontend localStorage overlay (T20); the Rust
        // search has no archive parameter and never hides a stored session.
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        for index in 0..3 {
            let record = session(
                &repository,
                WORKSPACE_A,
                &format!("archived-candidate {index}"),
            );
            append(
                &repository,
                record.id,
                Role::User,
                vec![MessagePart::text("shared composer token")],
            );
        }
        let hits = run_search(&repository, "composer", None);
        assert_eq!(hits.len(), 3);
    }

    #[test]
    fn snippet_truncation_whitespace_and_markdown_cleanup() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let target = session(&repository, WORKSPACE_A, "Markdown notes");
        let long_prefix = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau".repeat(3);
        let body = format!(
            "# Heading\n\n**Composer**  \t`markdown`\u{0007}\n\n```rust\nfn hidden() {{}}\n```\n{long_prefix} **COMPOSER** needs work\u{0000}\n\n- bullet item"
        );
        append(
            &repository,
            target.id,
            Role::Assistant,
            vec![MessagePart::text(body)],
        );

        let hits = run_search(&repository, "composer", None);
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];
        assert_eq!(hit.match_count, 2);
        let snippet = &hit.snippets[0];
        assert_eq!(snippet.source, SearchSource::Message);
        assert!(snippet.text.chars().count() <= SEARCH_SNIPPET_MAX_CHARS);
        assert!(!snippet.text.contains('\n'));
        assert!(!snippet.text.contains('\t'));
        assert!(!snippet.text.contains('\u{0007}'));
        assert!(!snippet.text.contains('\u{0000}'));
        assert!(!snippet.text.contains("```"));
        assert!(!snippet.text.contains("**"));
        assert!(!snippet.text.contains('`'));
        assert!(!snippet.text.contains('#'), "heading marker is stripped");
        assert!(
            !snippet.text.contains("rust"),
            "fence info string is markup: {}",
            snippet.text
        );
        assert!(
            snippet.text.contains("Heading Composer markdown"),
            "heading text stays, markers disappear: {}",
            snippet.text
        );
        assert_eq!(
            snippet_at(&snippet.text, &snippet.highlights[0]),
            "Composer",
            "highlight survives markdown stripping"
        );
        assert!(snippet.text.starts_with('…') || snippet.text.ends_with('…'));

        // Sanitizer unit checks independent of the window.
        assert_eq!(
            sanitize_snippet_text("# Title\n**bold** and `code`\n- item\n\n`x`\t\u{0007}y"),
            "Title bold and code item x y"
        );
        assert_eq!(sanitize_snippet_text("a\u{200B}b  c"), "ab c");
    }

    #[test]
    fn very_long_match_is_shortened_to_the_snippet_budget() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let target = session(&repository, WORKSPACE_A, "Long match");
        // 70-char query > SEARCH_SNIPPET_MAX_MATCH_CHARS (64); the stored body
        // holds two adjacent 70-char runs.
        let query = "q".repeat(70);
        let body = format!("prefix {} suffix", "q".repeat(140));
        append(
            &repository,
            target.id,
            Role::User,
            vec![MessagePart::text(body)],
        );

        let hits = run_search(&repository, &query, None);
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].match_count, 2,
            "adjacent runs are two non-overlapping matches"
        );
        let snippet = &hits[0].snippets[0];
        assert!(snippet.text.chars().count() <= SEARCH_SNIPPET_MAX_CHARS);
        assert!(
            snippet.text.ends_with('…'),
            "long match is shortened with an ellipsis: {}",
            snippet.text
        );
        assert_eq!(snippet.highlights.len(), 1);
        let marked = snippet_at(&snippet.text, &snippet.highlights[0]);
        assert!(marked.chars().count() <= SEARCH_SNIPPET_MAX_MATCH_CHARS);
        assert!(marked.chars().all(|c| c == 'q'));

        // Two separated 70-char occurrences still count both even though only
        // the first is shown.
        let body2 = format!("{} {}", "q".repeat(70), "q".repeat(70));
        let target2 = session(&repository, WORKSPACE_B, "Long match two");
        append(
            &repository,
            target2.id,
            Role::User,
            vec![MessagePart::text(body2)],
        );
        let hits2 = run_search(&repository, &query, None);
        assert_eq!(hits2.len(), 2);
        let second = hits2
            .iter()
            .find(|hit| hit.session.id == target2.id)
            .expect("second hit");
        assert_eq!(second.match_count, 2);
    }

    #[test]
    fn unicode_case_folding_and_utf16_highlights() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let target = session(&repository, WORKSPACE_A, "Café notes");
        let body = "😀 ÉCLAIR composer — naïve résumé";
        append(
            &repository,
            target.id,
            Role::User,
            vec![MessagePart::text(body)],
        );

        let hits = run_search(&repository, "éclair", None);
        assert_eq!(hits.len(), 1);
        let snippet = &hits[0].snippets[0];
        assert_eq!(snippet.highlights.len(), 1);
        assert_eq!(snippet_at(&snippet.text, &snippet.highlights[0]), "ÉCLAIR");
        // The emoji is two UTF-16 units, so the highlight cannot use Rust byte
        // or scalar offsets.
        let before: Vec<u16> = snippet
            .text
            .encode_utf16()
            .take(snippet.highlights[0].start as usize)
            .collect();
        assert_eq!(before.len(), 3, "😀 (2 units) + space (1 unit)");
        assert_eq!(String::from_utf16(&before).expect("utf16"), "😀 ");

        let naive = run_search(&repository, "NAÏVE", None);
        assert_eq!(naive.len(), 1);
        assert_eq!(
            snippet_at(
                &naive[0].snippets[0].text,
                &naive[0].snippets[0].highlights[0]
            ),
            "naïve"
        );

        // Titles are case-folded too.
        let title = run_search(&repository, "CAFÉ", None);
        assert_eq!(title.len(), 1);
        assert_eq!(title[0].snippets[0].source, SearchSource::Title);
        assert_eq!(
            snippet_at(
                &title[0].snippets[0].text,
                &title[0].snippets[0].highlights[0]
            ),
            "Café"
        );
    }

    #[test]
    fn empty_sessions_and_unmatched_content_do_not_produce_hits() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let _empty = session(&repository, WORKSPACE_A, "No matches here");
        let target = session(&repository, WORKSPACE_B, "Has unrelated text");
        append(
            &repository,
            target.id,
            Role::User,
            vec![MessagePart::text("nothing relevant in this transcript")],
        );

        assert!(run_search(&repository, "composer", None).is_empty());
        assert!(run_search(&repository, "zzzz-never-present", None).is_empty());
    }

    #[test]
    fn snippets_are_capped_at_two_and_never_duplicated() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let target = session(&repository, WORKSPACE_A, "Several mentions");
        append(
            &repository,
            target.id,
            Role::User,
            vec![
                MessagePart::text("composer in the first part"),
                MessagePart::text("composer in the second part"),
                MessagePart::text("composer in the third part"),
            ],
        );
        let hits = run_search(&repository, "composer", None);
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];
        assert_eq!(hit.match_count, 3);
        assert_eq!(hit.snippets.len(), SEARCH_MAX_SNIPPETS);
        assert_ne!(hit.snippets[0].text, hit.snippets[1].text);
        assert!(hit.snippets[0].text.contains("first"));
        assert!(hit.snippets[1].text.contains("second"));
    }

    #[test]
    fn one_thousand_messages_are_searched_within_budget_and_found() {
        let repository = SqliteRepository::open_in_memory().expect("open repo");
        let mut sessions = Vec::new();
        for index in 0..10 {
            let record = session(&repository, WORKSPACE_A, &format!("Thread {index}"));
            for message_index in 0..100 {
                let text = if index == 7 && message_index == 84 {
                    "the rare needle-token hides here".to_owned()
                } else {
                    format!("filler message {message_index} in thread {index} with common words")
                };
                append(
                    &repository,
                    record.id,
                    if message_index % 2 == 0 {
                        Role::User
                    } else {
                        Role::Assistant
                    },
                    vec![MessagePart::text(text)],
                );
            }
            sessions.push(record);
        }
        assert_eq!(sessions.len(), 10);

        let started = std::time::Instant::now();
        let hits = run_search(&repository, "needle-token", None);
        let elapsed = started.elapsed();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session.id, sessions[7].id);
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "search took {elapsed:?}"
        );

        // A common token hits many messages; counts stay bounded and correct.
        let common = run_search(&repository, "filler message", None);
        assert_eq!(common.len(), 10, "default limit covers all ten threads");
        assert_eq!(common[0].match_count, 100);
    }

    #[test]
    fn helper_arithmetic_and_budget_invariants() {
        assert_eq!(truncate_to_chars("héllo", 2), "hé");
        assert_eq!(truncate_to_chars("hello", 10), "hello");
        assert_eq!(utf16_offset("😀a", 0), 0);
        assert_eq!(utf16_offset("😀a", 1), 2);
        assert_eq!(utf16_offset("😀a", 2), 3);
        assert_eq!(rank_score(0, 3), 30);
        assert_eq!(rank_score(1, 2), 1_000_021);
        let snippet_cap = SEARCH_SNIPPET_MAX_CHARS;
        assert!(snippet_cap <= 160);
        let session_cap = SEARCH_MAX_SESSIONS_SCANNED;
        let hit_cap = SEARCH_MAX_LIMIT as usize;
        assert!(session_cap >= hit_cap);
        let message_cap = SEARCH_MAX_MESSAGES_SCANNED;
        assert!(message_cap > 1_000);
        let query_range = (SEARCH_MIN_QUERY_CHARS, SEARCH_MAX_QUERY_CHARS);
        assert!(query_range.1 >= query_range.0);
        assert_eq!(normalize_query("  abc  "), "abc");
        assert_eq!(normalize_query(&"é".repeat(250)).chars().count(), 200);
    }

    #[test]
    fn deep_matches_in_long_markdown_use_the_original_message_and_visible_unicode_window() {
        let db = SqliteRepository::open_in_memory().unwrap();
        for (prefix, query) in [("ascii ", "focalpoint"), ("漢🌊 ", "焦点🧭")] {
            let row = session(&db, WORKSPACE_A, "Other heading");
            let original = format!(
                "First words {}\n## Last heading\n🦀 context **{query}** details {} End marker",
                prefix.repeat(2300),
                "tail ".repeat(55)
            );
            assert!(original.find(query).unwrap() > 400);
            assert!(original.chars().count() < SEARCH_MAX_PART_SCAN_CHARS);
            let message = Message::text(row.id, Role::Assistant, original, 1_700_000_000_000);
            db.append_message(&message).unwrap();
            append(
                &db,
                row.id,
                Role::Assistant,
                vec![MessagePart::reasoning(format!("hidden {query}"), None)],
            );
            let rows = [row];
            let desktop = search_sessions(&db, &rows, query, None).unwrap();
            let cli = opencode_tui::cli::search::search_sessions(&db, &rows, query, None).unwrap();
            assert_eq!((desktop.len(), cli.len()), (1, 1));
            assert_eq!((desktop[0].message_matches, cli[0].message_matches), (1, 1));
            let snippet = &desktop[0].snippets[0];
            assert_eq!(snippet.message_id, Some(message.id));
            assert_eq!(snippet.highlights.len(), 1);
            assert_eq!(snippet_at(&snippet.text, &snippet.highlights[0]), query);
            // The highlighted desktop preview presents prose. The CLI preserves the Markdown source.
            for (text, expected) in [
                (
                    &snippet.text,
                    format!("Last heading 🦀 context {query} details"),
                ),
                (
                    &cli[0].snippets[0].text,
                    format!("## Last heading 🦀 context **{query}** details"),
                ),
            ] {
                assert!(text.chars().count() <= SEARCH_SNIPPET_MAX_CHARS);
                assert!(text.starts_with('…') && text.ends_with('…'), "{text}");
                assert!(text.contains(&expected), "{text}");
                assert!(
                    !text.contains("First words")
                        && !text.contains("End marker")
                        && !text.contains("hidden")
                );
            }
        }
    }

    #[test]
    fn desktop_and_cli_share_visible_matches_and_reject_stale_titles() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = session(&db, WORKSPACE_A, "Signal summary");
        let other = session(&db, WORKSPACE_B, "Unrelated");
        append(
            &db,
            row.id,
            Role::User,
            vec![
                MessagePart::text("signal report"),
                MessagePart::recording(
                    "audio/wav",
                    "never-leak",
                    Some("secret-folder/chime.wav".into()),
                ),
                MessagePart::recording("audio/wav", "never-leak", None),
            ],
        );
        append(
            &db,
            row.id,
            Role::Assistant,
            vec![
                MessagePart::tool_call(
                    "id",
                    "search",
                    serde_json::json!({"name":["signal", "signal"]}),
                ),
                MessagePart::reasoning("private-needle", None),
            ],
        );
        append(
            &db,
            other.id,
            Role::User,
            vec![MessagePart::text("Signal signal signal signal signal")],
        );
        db.set_session_archived(row.id, true).unwrap();
        let rows = db.list_sessions().unwrap();
        let both = |query| {
            (
                search_sessions(&db, &rows, query, None).unwrap(),
                opencode_tui::cli::search::search_sessions(&db, &rows, query, None).unwrap(),
            )
        };

        // Both whole-library searches include archived rows, so the
        // desktop Show archived control can reveal the same ranked hit.
        let (desktop, cli) = both("signal");
        assert_eq!(desktop.len(), 2);
        assert_eq!(cli.len(), 2);
        assert_eq!(desktop[0].session.id, row.id);
        assert_eq!(
            (
                desktop[0].title_matches,
                desktop[0].message_matches,
                desktop[0].tool_matches
            ),
            (1, 1, 2)
        );
        for (left, right) in desktop.iter().zip(cli) {
            assert_eq!(
                (
                    left.session.id,
                    left.score,
                    left.match_count,
                    left.title_matches,
                    left.message_matches,
                    left.tool_matches
                ),
                (
                    right.session.id,
                    right.score,
                    right.match_count,
                    right.title_matches,
                    right.message_matches,
                    right.tool_matches
                )
            );
        }
        let (desktop, cli) = both("chime.wav");
        assert_eq!(desktop[0].snippets[0].text, "chime.wav");
        assert_eq!(desktop[0].snippets[0].message_id, None);
        assert_eq!(cli[0].snippets[0].text, "audio chime.wav");
        let (desktop, cli) = both("audio.wav");
        assert!(
            desktop.is_empty(),
            "unnamed recordings have no desktop search label"
        );
        assert_eq!(cli[0].snippets[0].text, "audio audio.wav");
        for private in ["never-leak", "secret-folder", "private-needle"] {
            let (desktop, cli) = both(private);
            assert!(desktop.is_empty() && cli.is_empty());
        }
        db.update_session_title(row.id, "New heading").unwrap();
        let (desktop, cli) = both("summary");
        assert!(desktop.is_empty() && cli.is_empty());
        let (desktop, cli) = both("chime.wav");
        assert!(desktop.is_empty() && cli.is_empty());
    }

    #[test]
    fn disk_search_keeps_tool_names_and_summary_without_exposing_unreviewed_tasks() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = session(&db, WORKSPACE_A, "Project plan");
        // Neither search surface holds a checked runtime for every project.
        // This includes both the most recent success and a later failed call.
        for (id, failed) in [("current", false), ("failed", true)] {
            append(
                &db,
                row.id,
                Role::Assistant,
                vec![MessagePart::tool_call(
                    id,
                    "todowrite",
                    serde_json::json!({"todos":[{
                        "id":"remote-unreviewed",
                        "status":"pending",
                        "content":format!("{id}-credential"),
                        "ignored":"field-copy"
                    }]}),
                )],
            );
            append(
                &db,
                row.id,
                Role::Tool,
                vec![MessagePart::tool_result(
                    id,
                    "todowrite",
                    "private-result",
                    failed,
                    false,
                )],
            );
        }
        append(
            &db,
            row.id,
            Role::User,
            vec![MessagePart::compaction(
                "Résumé available\n\n## Current todo list\n- [pending] protected (id: server-id)",
                row.id,
            )],
        );
        let sessions = db.list_sessions().unwrap();
        let both = |query| {
            (
                search_sessions(&db, &sessions, query, None).unwrap(),
                opencode_tui::cli::search::search_sessions(&db, &sessions, query, None).unwrap(),
            )
        };
        for hidden in [
            "remote-unreviewed",
            "current-credential",
            "failed-credential",
            "field-copy",
            "private-result",
            "server-id",
            "protected",
            "pending",
            "current todo list",
        ] {
            let (desktop, cli) = both(hidden);
            assert!(
                desktop.is_empty() && cli.is_empty(),
                "unexpected private match"
            );
        }
        let (desktop, cli) = both("todowrite");
        assert_eq!(desktop[0].tool_matches, 4);
        assert_eq!(cli[0].tool_matches, 4);
        assert!(desktop[0]
            .snippets
            .iter()
            .all(|s| s.text == "todowrite" && s.message_id.is_none()));
        assert!(cli[0].snippets.iter().all(|s| s.text == "todowrite"));
        let (desktop, cli) = both("résumé");
        assert_eq!(desktop[0].snippets[0].text, "Résumé available");
        assert_eq!(cli[0].snippets[0].text, "Résumé available");
    }
}
