// Pure helpers for T24 full-text session search: query state/min-length rules,
// safe snippet highlight splitting (host-provided UTF-16 offsets), labels, and
// archived/pinned ordering over ranked hits. No DOM or Tauri access.

import type { HomeOverview, HomeSession, MessageDto, ProjectDto, SearchHighlight, SearchSource, SessionSearchCriteria, SessionSearchHit, SessionSearchVisibility, VisibleSessionSearch } from '../contract';
import { closedOwner } from './closedTabHistory';
import { startsBackgroundReport } from './backgroundReport';
import type { HomeBoard } from './homeQuick';
import { normalizeSessionId } from './sessionMentions';
import { validAccessWorkspace } from './workspaceAccess';
import { excludeArchived, excludeHidden, orderPinnedFirst } from './sessionState';

/** Empty value means All projects. Never infer a project from its label,
 * collapse case, or resolve a path supplied by the search field. */
export function searchProjectOptions(projects: readonly ProjectDto[]) {
  const labels = new Map<string, string>();
  const counts = new Map<string, number>([['All projects', 1], ['Project unavailable', 1]]);
  for (const { path, name } of projects) {
    if (!path || labels.has(path)) continue;
    const label = name.trim() || path;
    labels.set(path, label);
    counts.set(label, (counts.get(label) ?? 0) + 1);
  }
  for (const [path, label] of labels) {
    if ((counts.get(label) ?? 0) > 1) labels.set(path, path);
  }
  return labels;
}

/** Shortest trimmed query (Unicode characters) that runs a host search. */
export const SEARCH_MIN_QUERY_CHARS = 2;
/** Longest query sent to the host; the backend applies the same clamp. */
export const SEARCH_QUERY_MAX_CHARS = 200;
/** Number of ranked session hits requested from `search_sessions`. */
export const SEARCH_RESULT_LIMIT = 50;
/** Matches the desktop host's maximum, only requested by Show more. */
export const SEARCH_EXPANDED_LIMIT = 100;
/** Debounce before a keystroke becomes a host search request. */
export const SEARCH_DEBOUNCE_MS = 180;

/** `empty` → recents, `too-short` → min-length hint, `ready` → search. */
export type SearchQueryState = 'empty' | 'too-short' | 'ready';

export interface SearchOwner {
  sessionId: string;
  workspace: string;
  createdAt: number;
}

export interface SearchTarget extends SearchOwner {
  messageId: string;
  query: string;
}

const UUID = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/;

/** A title match opens the chat normally. Message-only results lead to the
 * selected snippet, or the first displayed snippet when opening the row. */
export function searchTarget(hit: SessionSearchHit, value: string, index = 0): SearchTarget | null {
  const query = value.trim();
  const snippet = hit.snippets[index];
  if (hit.parent_id !== null || hit.title_matches !== 0 || !(hit.message_matches > 0) ||
      snippet?.source !== 'message' || !snippet.message_id || !UUID.test(snippet.message_id) ||
      !UUID.test(hit.id) || !validAccessWorkspace(hit.workspace_path) ||
      !Number.isSafeInteger(hit.created_at) || hit.created_at < 0 ||
      searchQueryState(query) !== 'ready' || searchCharCount(query) > SEARCH_QUERY_MAX_CHARS) return null;
  return {
    sessionId: hit.id, workspace: hit.workspace_path, createdAt: hit.created_at,
    messageId: snippet.message_id, query,
  };
}

/** Search snippets are sanitized excerpts and cannot establish transcript
 * identity. Require a single exact stored record and let Find check what
 * is actually visible after formatting. */
export function matchesSearchMessage(target: SearchTarget, messages: readonly MessageDto[]): boolean {
  const matches = messages.filter((item) => item.id === target.messageId);
  const message = matches[0];
  if (matches.length !== 1 || !message || message.session_id !== target.sessionId ||
      (message.role !== 'user' && message.role !== 'assistant')) return false;
  if (message.role === 'user' &&
      message.parts.some(part => part.type === 'text' && startsBackgroundReport(part.text))) return false;
  const needle = target.query.toLowerCase();
  return message.parts.some((part) => part.type === 'text' && part.text.toLowerCase().includes(needle));
}

/** Count Unicode scalar values so one emoji is one character, not two. */
export function searchCharCount(text: string): number {
  return Array.from(text).length;
}

/**
 * Decide what the Search view should show for a raw query: an empty query
 * keeps the recent list, a one-character query shows the min-length hint, and
 * two or more characters run the full-text search.
 */
export function searchQueryState(query: string): SearchQueryState {
  const count = searchCharCount(query.trim());
  if (count === 0) return 'empty';
  return count < SEARCH_MIN_QUERY_CHARS ? 'too-short' : 'ready';
}

/** Trim the query for display and for the `query` wire argument. */
export function normalizeSearchQuery(query: string): string {
  return query.trim();
}

/** One plain-text run of a snippet; `match` runs render inside `<mark>`. */
export interface HighlightSegment {
  text: string;
  match: boolean;
}

function isLowSurrogate(codeUnit: number): boolean {
  return codeUnit >= 0xdc00 && codeUnit <= 0xdfff;
}

/** Nudge an offset so a highlight never splits a surrogate pair. */
function snapStart(text: string, offset: number): number {
  if (offset <= 0 || offset >= text.length) return offset;
  return isLowSurrogate(text.charCodeAt(offset)) ? offset - 1 : offset;
}

function snapEnd(text: string, offset: number): number {
  if (offset <= 0 || offset >= text.length) return offset;
  return isLowSurrogate(text.charCodeAt(offset)) ? offset + 1 : offset;
}

/**
 * Split `text` into React-safe plain-text segments from the host's highlight
 * ranges (UTF-16 code-unit offsets, the units `String.prototype.slice` uses).
 *
 * Offsets are clamped to the string, malformed/non-finite/empty ranges are
 * ignored, unsorted/overlapping ranges are merged, and a range that would cut
 * a surrogate pair is widened to include both halves. Joining the returned
 * segments always reproduces `text` exactly, so text is only ever rendered as
 * React text children — never parsed as HTML.
 */
export function highlightSegments(
  text: string,
  highlights: readonly SearchHighlight[],
): HighlightSegment[] {
  if (text.length === 0) return [];
  const length = text.length;
  const ranges: { start: number; end: number }[] = [];
  for (const highlight of highlights) {
    if (!Number.isFinite(highlight.start) || !Number.isFinite(highlight.end)) continue;
    let start = Math.min(length, Math.max(0, Math.trunc(highlight.start)));
    let end = Math.min(length, Math.max(0, Math.trunc(highlight.end)));
    start = snapStart(text, start);
    end = snapEnd(text, end);
    if (end > start) ranges.push({ start, end });
  }
  ranges.sort((left, right) => left.start - right.start || left.end - right.end);
  const merged: { start: number; end: number }[] = [];
  for (const range of ranges) {
    const last = merged[merged.length - 1];
    if (last !== undefined && range.start <= last.end) {
      if (range.end > last.end) last.end = range.end;
    } else {
      merged.push({ ...range });
    }
  }
  const segments: HighlightSegment[] = [];
  let cursor = 0;
  for (const range of merged) {
    if (range.start > cursor) {
      segments.push({ text: text.slice(cursor, range.start), match: false });
    }
    segments.push({ text: text.slice(range.start, range.end), match: true });
    cursor = range.end;
  }
  if (cursor < length) {
    segments.push({ text: text.slice(cursor), match: false });
  }
  return segments;
}

/** `1 match` / `3 matches` label for a hit (counts are clamped to >= 0). */
export function matchCountLabel(count: number): string {
  const value = Number.isFinite(count) ? Math.max(0, Math.trunc(count)) : 0;
  return `${value} ${value === 1 ? 'match' : 'matches'}`;
}

/** `1 session` / `3 sessions` terse summary/count label. */
export function sessionCountLabel(count: number): string {
  const value = Number.isFinite(count) ? Math.max(0, Math.trunc(count)) : 0;
  return `${value} ${value === 1 ? 'session' : 'sessions'}`;
}

const SOURCE_LABELS: Record<SearchSource, string> = {
  title: 'title',
  message: 'message',
  tool: 'tool',
};

/** Quiet source badge label (`title` / `message` / `tool`). */
export function sourceLabel(source: SearchSource): string {
  return SOURCE_LABELS[source] ?? source;
}

/** Filtering/order options for search hits, mirroring the T20 + T31 overlay. */
export interface SearchHitFilterOptions {
  archivedIds: readonly string[];
  /** Hidden session ids (T31): hidden unless "Show hidden" is on. */
  hiddenIds?: readonly string[];
  /** Pinned session ids (T20): pinned hits sort first, stable. */
  pinnedIds?: readonly string[];
  /** Include archived hits (the "Show archived" toggle). */
  showArchived: boolean;
  /** Include hidden hits (the "Show hidden" toggle, T31). */
  showHidden?: boolean;
}

const FILTER_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const validFilterId = (value: string) => typeof value === 'string' && FILTER_ID.test(value)
  && value !== '00000000-0000-0000-0000-000000000000';

/** Home is bounded. An older foreign result may have no entry there,
 * but a known owner must agree with the result we are about to open.
 * Native navigation verifies all three fields even on an inventory miss. */
export function searchOwnerMatches(row: HomeSession, board: HomeBoard, overview: HomeOverview | null) {
  return row.parent_id === null && searchOwnerValid({
    sessionId: row.id, workspace: row.workspace_path, createdAt: row.created_at,
  }, board, overview);
}

/** Also used for root owners returned without title or transcript metadata. */
export function searchOwnerValid(
  { sessionId: id, workspace, createdAt }: SearchOwner, board: HomeBoard, overview: HomeOverview | null,
) {
  if (!validFilterId(id) || !validAccessWorkspace(workspace) ||
      !Number.isSafeInteger(createdAt) || createdAt <= 0 || (overview && overview.workspace_path !== board.workspacePath)) return false;
  for (const rows of [board.sessions, overview?.sessions ?? []]) {
    let found = false;
    for (const item of rows) {
      if (normalizeSessionId(item.id) !== id) continue;
      if (found || item.id !== id) return false;
      found = true;
    }
  }
  const owner = closedOwner({ board, overview }, id);
  return owner === undefined ? workspace !== board.workspacePath :
    owner !== null && owner.workspace === workspace && owner.createdAt === createdAt;
}

/** Stored preferences predate the native search contract and can contain
 * obsolete non-UUID entries. Only real session identities can affect the
 * result. Keep saved preferences intact and never trim a valid exclusion. */
export function searchPreferenceIds(ids: readonly string[]): readonly string[] {
  if (!ids.length) return ids;
  const valid = new Set<string>();
  for (const raw of ids) {
    if (typeof raw !== 'string' || raw.length !== 36) continue;
    const id = raw.toLowerCase();
    if (validFilterId(id)) valid.add(id);
  }
  return [...valid];
}

/** Stable request identity. Native archives and the pending/empty union
 * can outgrow the local preference limit, including in other projects. */
export function searchFilterKey(
  options: SearchHitFilterOptions,
  pending: readonly string[],
  empty: readonly string[],
  criteria?: SessionSearchCriteria,
): string | null {
  const visibility: SessionSearchVisibility = {
    hidden: [...new Set(options.hiddenIds)].sort(),
    archived: [...new Set(options.archivedIds)].sort(),
    pinned: [...new Set(options.pinnedIds)].sort(),
    omitted: [...new Set([...pending, ...empty])].sort(),
    showArchived: options.showArchived,
    showHidden: !!options.showHidden,
    ...(criteria ? { criteria } : {}),
  };
  const { hidden, archived, pinned, omitted } = visibility;
  if (hidden.length > 500 || pinned.length > 500 || archived.length > 8192 || omitted.length > 8192 ||
      ![hidden, archived, pinned, omitted].every((ids) => ids.every(validFilterId))) return null;
  return JSON.stringify(visibility);
}

/** A filtered reply carries counts for excluded rows without their IDs or
 * text. Enforce the requested exclusions before retaining it in state. */
export function checkedSearchPage(
  page: VisibleSessionSearch | SessionSearchHit[],
  filters: SessionSearchVisibility,
  limit: typeof SEARCH_RESULT_LIMIT | typeof SEARCH_EXPANDED_LIMIT = SEARCH_RESULT_LIMIT,
): {
  hits: SessionSearchHit[];
  counts: { archived: number; hidden: number; archivedRows: string[] } | null;
  next?: VisibleSessionSearch['next'];
  partial?: true;
} {
  if (Array.isArray(page)) {
    // A bounded legacy page cannot be re-ranked or date-filtered locally.
    if (filters.criteria || filters.cursor) throw new Error('This app version cannot apply these filters. Reset filters or update the app.');
    return { hits: page, counts: null };
  }
  const invalid = () => new Error('The search results changed. Try again.');
  const count = (value: number) => Number.isSafeInteger(value) && value >= 0 && value <= 500;
  if (!page || !Array.isArray(page.hits) || page.hits.length > limit ||
      !count(page.hidden_count) || !count(page.archived_count)) throw invalid();
  // A continuation belongs to this result only. Never follow a malformed,
  // looping or contradictory page, even if the individual hits look valid.
  const { next, partial } = page;
  if ((next !== undefined && (!next || typeof next.cursor !== 'string' ||
        !/^[0-9a-f]{36}$/.test(next.cursor) || next.cursor === filters.cursor ||
        (next.kind !== 'matches' && next.kind !== 'older') ||
        (next.kind === 'matches' && page.hits.length !== limit))) ||
      (partial !== undefined && (partial !== true || page.hits.length > 1))) throw invalid();
  const excluded = new Set(filters.omitted);
  const hidden = new Set(filters.hidden);
  const archived = new Set(filters.archived);
  const archivedRows: string[] = [];
  let hiddenRows = 0;
  for (const row of page.hits) {
    if (!row || row.parent_id !== null || !validFilterId(row.id) || excluded.has(row.id) ||
        typeof row.archived !== 'boolean' || (!row.archived && archived.has(row.id)) ||
        (row.archived && !filters.showArchived) || (hidden.has(row.id) && !filters.showHidden)) throw invalid();
    excluded.add(row.id);
    if (row.archived) archivedRows.push(row.id);
    if (hidden.has(row.id)) hiddenRows++;
  }
  if (archivedRows.length > page.archived_count || hiddenRows > page.hidden_count) throw invalid();
  return {
    hits: page.hits, counts: { archived: page.archived_count, hidden: page.hidden_count, archivedRows },
    ...(next ? { next: { kind: next.kind, cursor: next.cursor } } : {}),
    ...(partial ? { partial } : {}),
  };
}

/**
 * Archived hits are hidden unless "Show archived" is on; hidden hits are hidden
 * unless "Show hidden" is on (T31); within the visible set the host's relevance
 * order is preserved and pinned sessions sort first (T20) via a stable sort.
 * Inputs are never mutated.
 */
export function visibleSearchHits(
  hits: readonly SessionSearchHit[],
  options: SearchHitFilterOptions,
): SessionSearchHit[] {
  let kept: SessionSearchHit[] = [...hits];
  if (!options.showArchived) kept = excludeArchived(kept, options.archivedIds);
  if (!options.showHidden) kept = excludeHidden(kept, options.hiddenIds ?? []);
  return orderPinnedFirst(kept, options.pinnedIds ?? []);
}

/** How many of these hits are archived (the "Show archived (N)" count). */
export function archivedSearchHitCount(
  hits: readonly SessionSearchHit[],
  archivedIds: readonly string[],
): number {
  if (hits.length === 0 || archivedIds.length === 0) return 0;
  const archived = new Set(archivedIds);
  let count = 0;
  for (const hit of hits) {
    if (archived.has(hit.id)) count += 1;
  }
  return count;
}

/** How many of these hits are hidden (the "Show hidden (N)" count, T31). */
export function hiddenSearchHitCount(
  hits: readonly SessionSearchHit[],
  hiddenIds: readonly string[],
): number {
  if (hits.length === 0 || hiddenIds.length === 0) return 0;
  const hidden = new Set(hiddenIds);
  let count = 0;
  for (const hit of hits) {
    if (hidden.has(hit.id)) count += 1;
  }
  return count;
}
