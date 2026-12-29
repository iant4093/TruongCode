// T44 — `@sessions` mentions and clickable session links.
//
// Pure helpers shared by the composer popup (`Composer.tsx`), the transcript
// (`TurnCard.tsx` / `MarkdownView.tsx`) and `App.tsx`. No React, DOM or Tauri
// access here so every rule is unit-testable.
//
// Token format: `@session:<uuid>` — the same shape as OpenCode's
// `@session:ses_<id>` inline session links, adapted to TruongCode's UUID
// session ids. The token is plain prompt text: the runtime never expands
// another session's transcript into context (OpenCode core does not either).
// Selecting a row inserts `@session:<uuid> ` at the caret and the message is
// stored/sent verbatim; rendering only adds a clickable chip around the token.

import type { HomeOverview, HomeSession, SessionDto } from '../contract';
import type { HomeBoard } from './homeQuick';
import { validAccessWorkspace } from './workspaceAccess';
import { formatRelativeTime, truncate } from './format';
import { homeSessionProject, homeSessionTitle, compareHomeSessions } from './home';
import type { SessionUiState } from './sessionState';
import { SESSION_TITLE_MAX_CHARS, validateSessionTitle } from './sessions';
import { workspaceBasename } from './view';

/** Prefix of an inline session mention token (`@session:<uuid>`). */
export const SESSION_MENTION_PREFIX = '@session:';
/** Token body passed to `applyMention` (which prepends the `@`). */
export const SESSION_MENTION_TARGET_PREFIX = 'session:';

/** Maximum session rows offered in the `@` popup Sessions group. */
export const MAX_SESSION_ITEMS = 6;
/**
 * Maximum number of session chips rendered inside one message text. Extra
 * tokens stay as plain text (raw tokens are never lost or rewritten).
 */
export const MAX_SESSION_MENTIONS_PER_TEXT = 20;
/** Maximum characters kept in a chip label (the full title stays in the tooltip). */
export const SESSION_LINK_LABEL_MAX_CHARS = 60;
/** Leading UUID characters used as the fallback label for unknown/untitled sessions. */
export const SESSION_SHORT_ID_LENGTH = 8;
/**
 * Upper bound of sessions handed to the composer mention picker. The Home
 * overview is already bounded to 200 recent top-level sessions; this keeps the
 * helper safe if a caller passes an unbounded list.
 */
export const MAX_MENTION_SESSIONS = 200;

/** Canonical hyphenated UUID (any version; TruongCode session ids are UUIDs). */
const SESSION_ID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/i;
const SESSION_ID_PATTERN = new RegExp('^' + SESSION_ID.source + '$', 'i');

export function mayContainSessionId(text: string) {
  return text.length >= 36 && text.includes('-') && SESSION_ID.test(text);
}

/** Only a canonical UUID, or one complete inline code span enclosing a
 * single UUID or explicit token. Keep the literal spelling for copying. */
export function siblingSessionId(raw: string) {
  if (SESSION_ID_PATTERN.test(raw)) return raw.toLowerCase();
  if (raw.length > 80) return null;
  const inside = /^(\x60{1,8})[ \t]*([@:\w-]+)[ \t]*\1$/.exec(raw)?.[2];
  return inside ? normalizeSessionId(inside) ?? parseSessionMention(inside) : null;
}

export function sessionIdCandidates(text: string) {
  return text.matchAll(new RegExp(SESSION_ID.source, 'gi'));
}

/**
 * Full-token pattern, mirroring OpenCode's session-mention boundaries
 * (`(?<![\w/:@-])(?:@session:)?(ses_…)(?![\w/-])`):
 *
 *  * the `@` must not be glued to a word character, `/`, `:`, `@` or `-` — so
 *    e-mail addresses (`me@session:…`), URLs/paths (`/x/@session:…`),
 *    `@@session:…` and `x-@session:…` never match;
 *  * the UUID must be complete and canonical (8-4-4-4-12 hex) and must not be
 *    followed by a word character, `/` or `-` — so a longer id or path never
 *    matches a prefix;
 *  * surrounding punctuation (`,`, `.`, `)`, quotes, Markdown emphasis) is
 *    fine and stays plain text.
 */
const SESSION_MENTION_GLOBAL =
  /(?<![\w/:@-])@session:([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})(?![\w/-])/g;

/** Anchored form used by the Markdown inline extension (context passed in). */
const SESSION_MENTION_AT_START =
  /^@session:([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})/;

/** Characters that block a mention when they directly precede its `@`. */
const BLOCKED_BEFORE = new Set(['/', ':', '@', '-']);

function isWordChar(char: string): boolean {
  return /[A-Za-z0-9_]/.test(char);
}

function blockedBefore(char: string): boolean {
  return char.length > 0 && (isWordChar(char) || BLOCKED_BEFORE.has(char));
}

function blockedAfter(char: string): boolean {
  return char.length > 0 && (isWordChar(char) || char === '/' || char === '-');
}

/** Normalized lowercase UUID, or `null` when `raw` is not a canonical UUID. */
export function normalizeSessionId(raw: string): string | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim().toLowerCase();
  return SESSION_ID_PATTERN.test(trimmed) ? trimmed : null;
}

/** Whether a session id can be serialized as one unambiguous `@session:` token. */
export function isMentionableSessionId(id: string): boolean {
  return normalizeSessionId(id) !== null;
}

/**
 * Token body (without the leading `@`) for `applyMention`: `session:<uuid>`.
 * `applyMention` prepends `@` and appends the trailing space → `@session:<uuid> `.
 */
export function sessionMentionTarget(id: string): string | null {
  const normalized = normalizeSessionId(id);
  return normalized === null ? null : `${SESSION_MENTION_TARGET_PREFIX}${normalized}`;
}

/** Full inline token for a session id: `@session:<lowercase uuid>`. */
export function sessionMentionToken(id: string): string | null {
  const target = sessionMentionTarget(id);
  return target === null ? null : `@${target}`;
}

/**
 * Match a complete session mention at the very start of `src`, given the
 * character that immediately precedes it in the full source text. Used by the
 * Markdown inline extension, where only the remaining source slice is visible.
 */
export function matchSessionMentionAtStart(
  src: string,
  previousChar = '',
): { id: string; raw: string } | null {
  if (blockedBefore(previousChar)) return null;
  const match = SESSION_MENTION_AT_START.exec(src);
  if (!match) return null;
  const raw = match[0];
  if (blockedAfter(src.charAt(raw.length))) return null;
  return { id: (match[1] ?? '').toLowerCase(), raw };
}

/** One parsed session mention inside plain text. */
export interface SessionMentionMatch {
  /** Normalized lowercase session UUID. */
  id: string;
  /** Exact source token (`@session:<uuid>`), preserved for copy/round-trip. */
  raw: string;
  /** UTF-16 start offset in the source text. */
  start: number;
  /** UTF-16 end offset (exclusive). */
  end: number;
}

/**
 * Find complete `@session:<uuid>` tokens in plain text, in order, capped at
 * `limit` (default and maximum [`MAX_SESSION_MENTIONS_PER_TEXT`]). Matches
 * beyond the cap remain plain text when tokenized.
 */
export function sessionMentions(
  text: string,
  limit: number = MAX_SESSION_MENTIONS_PER_TEXT,
): SessionMentionMatch[] {
  if (typeof text !== 'string' || !text.includes(SESSION_MENTION_PREFIX)) return [];
  const cap = Math.max(
    0,
    Math.min(
      Number.isFinite(limit) ? Math.trunc(limit) : MAX_SESSION_MENTIONS_PER_TEXT,
      MAX_SESSION_MENTIONS_PER_TEXT,
    ),
  );
  if (cap === 0) return [];
  const pattern = new RegExp(SESSION_MENTION_GLOBAL.source, 'g');
  const matches: SessionMentionMatch[] = [];
  for (let match = pattern.exec(text); match !== null; match = pattern.exec(text)) {
    const raw = match[0];
    matches.push({
      id: (match[1] ?? '').toLowerCase(),
      raw,
      start: match.index,
      end: match.index + raw.length,
    });
    if (matches.length >= cap) break;
  }
  return matches;
}

/** One rendered piece of plain text: literal text or a session mention. */
export type SessionTextSegment =
  | { kind: 'text'; text: string }
  | { kind: 'session'; id: string; raw: string };

/**
 * Split plain text into literal and session-mention segments. Joining the
 * segments' `text`/`raw` back together reproduces the input exactly. Text
 * (including any unsafe HTML) is always returned as data, never markup.
 */
export function tokenizeSessionMentions(
  text: string,
  limit: number = MAX_SESSION_MENTIONS_PER_TEXT,
): SessionTextSegment[] {
  if (typeof text !== 'string' || text.length === 0) return [];
  const matches = sessionMentions(text, limit);
  if (matches.length === 0) return [{ kind: 'text', text }];
  const segments: SessionTextSegment[] = [];
  let cursor = 0;
  for (const match of matches) {
    if (match.start > cursor) {
      segments.push({ kind: 'text', text: text.slice(cursor, match.start) });
    }
    segments.push({ kind: 'session', id: match.id, raw: match.raw });
    cursor = match.end;
  }
  if (cursor < text.length) {
    segments.push({ kind: 'text', text: text.slice(cursor) });
  }
  return segments;
}

/** The session id when `text` is exactly one (trimmed) mention token, else `null`. */
export function parseSessionMention(text: string): string | null {
  if (typeof text !== 'string') return null;
  const trimmed = text.trim();
  const match = matchSessionMentionAtStart(trimmed);
  if (!match || match.raw.length !== trimmed.length) return null;
  return match.id;
}

/** The composer supplies the token body (without the leading @). */
export function sessionQueryId(query: string): string | null {
  if (query.length !== SESSION_MENTION_TARGET_PREFIX.length + 36 || !query.startsWith(SESSION_MENTION_TARGET_PREFIX)) {
    return null;
  }
  return normalizeSessionId(query.slice(SESSION_MENTION_TARGET_PREFIX.length));
}

/** A chip's trimmed full title may be copied only from trusted session
 * metadata. Skip synthetic short labels, malformed and multi-line titles. */
export function copyableSessionTitle(value: unknown): string | null {
  if (typeof value !== 'string' || value.length > 2 * SESSION_TITLE_MAX_CHARS ||
      /[\p{Cc}\p{Cs}\p{Bidi_Control}\u2028\u2029]/u.test(value) || validateSessionTitle(value)) return null;
  return value.trim();
}

/** Short fallback label for an unknown/untitled session: first 8 UUID chars. */
export function shortSessionId(id: string): string {
  const normalized = normalizeSessionId(id);
  return (normalized ?? String(id ?? '').toLowerCase()).slice(0, SESSION_SHORT_ID_LENGTH);
}

/**
 * Label shown inside a clickable session chip: the (whitespace-collapsed,
 * bounded) session title when known, otherwise `Session <short-id>`.
 */
export function sessionLinkLabel(id: string, title?: string | null): string {
  // Keep ordinary whitespace readable, but don't let a directional override
  // or a control character impersonate another destination in a link.
  const clean = typeof title === 'string' && title.length <= 2 * SESSION_TITLE_MAX_CHARS
    ? copyableSessionTitle(title.replace(/[\r\n\t]/g, ' ')) : null;
  if (!clean) return `Session ${shortSessionId(id)}`;
  return truncate(clean, SESSION_LINK_LABEL_MAX_CHARS).replace(/[\ud800-\udbff]…$/, '…');
}

/** Known metadata for a session id, used to label/tooltip session chips. */
export interface SessionLinkTarget {
  id: string;
  title: string;
  workspacePath: string | null;
}

/** Any session-shaped source of title metadata (Home overview or board row). */
export interface SessionLinkSource {
  id: string;
  title: string;
  workspace_path?: string | null;
}

/**
 * Tooltip / accessible label for a session chip: `Open session: <label>` plus
 * the project basename when the session's workspace is known.
 */
export function sessionLinkTitle(
  id: string,
  target?: Pick<SessionLinkTarget, 'title' | 'workspacePath'> | null,
): string {
  const label = sessionLinkLabel(id, target?.title);
  const project = target?.workspacePath ? workspaceBasename(target.workspacePath) : '';
  return project.length > 0
    ? `Open session: ${label} · ${project}`
    : `Open session: ${label}`;
}

/**
 * Build the `id → title/workspace` lookup used by `@session:` chips. Keys are
 * normalized lowercase UUIDs; the first source wins (callers pass the
 * cross-workspace overview first). Invalid ids are ignored.
 */
export function buildSessionLinkIndex(
  sources: readonly SessionLinkSource[],
): ReadonlyMap<string, SessionLinkTarget> {
  const index = new Map<string, SessionLinkTarget>();
  for (const source of sources) {
    const id = normalizeSessionId(source.id);
    if (id === null || index.has(id)) continue;
    index.set(id, {
      id,
      title: typeof source.title === 'string' ? source.title : '',
      workspacePath:
        typeof source.workspace_path === 'string' && source.workspace_path.length > 0
          ? source.workspace_path
          : null,
    });
  }
  return index;
}

export type SessionLinkLookup = Pick<ReadonlyMap<string, SessionLinkTarget>, 'get'> & {
  /** Only the complete directory can distinguish an unknown ID from a blocked one. */
  unresolved?: (id: string) => boolean;
  /** A plain label map cannot vouch for a sibling's ownership. */
  sibling?: (id: string, source: string, workspace: string) => number | undefined;
};

// A missing local title is no reason to collapse unrelated IDs to the
// same short prefix. Keep the ID the user will review before lookup.
// Suppressed and ambiguous rows keep their neutral fallback.
export function sessionLinkPresentation(id: string, links?: SessionLinkLookup) {
  const target = links?.get(id);
  if (!target && links?.unresolved?.(id) && normalizeSessionId(id) === id) {
    return { label: id, title: 'Open session: ' + id };
  }
  return { label: sessionLinkLabel(id, target?.title), title: sessionLinkTitle(id, target) };
}

export interface SiblingSource {
  owner: (id: string) => number | undefined;
  current: (anchor: HTMLElement) => boolean;
}
type MentionRow = SessionDto & { workspace_path?: string };

// Keep only the rows we can display. Input order breaks exact ties.
function insertBest<T>(rows: T[], row: T, limit: number, compare: (a: T, b: T) => number) {
  if (rows.length === limit && compare(row, rows[limit - 1]) >= 0) return;
  let low = 0;
  let high = rows.length;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if (compare(row, rows[mid]) < 0) high = mid;
    else low = mid + 1;
  }
  rows.splice(low, 0, row);
  if (rows.length > limit) rows.pop();
}

function mergeMention<T extends MentionRow>(index: Map<string, T | null>, id: string, row: T, local?: string) {
  const previous = index.get(id);
  if (previous === null) return;
  if (previous && ((previous.workspace_path ?? local) !== (row.workspace_path ?? local) ||
      previous.created_at !== row.created_at)) {
    index.set(id, null);
  } else if (!previous || row.updated_at > previous.updated_at) {
    index.set(id, row);
  }
}

function distinctRoots(sessions: readonly HomeSession[]) {
  const index = new Map<string, HomeSession | null>();
  for (const row of sessions) {
    if (row.parent_id !== null) continue;
    const id = normalizeSessionId(row.id);
    if (id) mergeMention(index, id, row);
  }
  return index;
}

/** One lazy lookup shared by all transcript chips and the composer. Rows
 * belong to this immutable inventory only. Null means unavailable, while
 * absence leaves an explicit link eligible for a native owner lookup. */
export function sessionMentionDirectory(
  board: Pick<HomeBoard, 'sessions' | 'workspacePath' | 'activeSession'>,
  overview: HomeOverview | null,
  active: string | null,
  hidden: readonly string[],
  archived: readonly string[],
  pending: readonly string[],
) {
  let index: Map<string, MentionRow | null> | undefined;
  let repeated: Set<string> | undefined;
  const local = board.workspacePath;
  function inventory() {
    if (index) return index;
    const rows = new Map<string, MentionRow | null>();
    for (const ids of [hidden, archived, pending]) {
      for (const id of ids) rows.set(id.toLowerCase(), null);
    }
    const projects = new Map<string, number>();
    const current = overview?.workspace_path === local ? overview : null;
    for (const { path } of current?.projects ?? []) projects.set(path, (projects.get(path) ?? 0) + 1);
    const validLocal = validAccessWorkspace(local);
    function add(row: MentionRow, remote: boolean) {
      const id = normalizeSessionId(row.id);
      if (!id) return;
      const workspace = remote ? row.workspace_path : local;
      if (!validLocal || !workspace || id !== row.id || id === '00000000-0000-0000-0000-000000000000' ||
          row.parent_id !== null || !Number.isSafeInteger(row.created_at) || row.created_at <= 0 ||
          (row.workspace_path !== undefined && row.workspace_path !== workspace) ||
          (remote && (workspace === local ? !rows.has(id)
            : !validAccessWorkspace(workspace) || projects.get(workspace) !== 1))) {
        rows.set(id, null);
      } else mergeMention(rows, id, row, local);
    }
    for (const row of board.sessions) {
      // The active row and Home overview can legitimately corroborate a
      // local owner. A second local row with that ID is ambiguous.
      if (rows.get(row.id)) (repeated ??= new Set()).add(row.id);
      add(row, false);
    }
    if (board.activeSession) add(board.activeSession, false);
    for (const row of current?.sessions ?? []) add(row, true);
    index = rows;
    return rows;
  }

  function sibling(id: string, source: string, workspace: string) {
    if (workspace !== local || source !== active || source !== board.activeSession?.id || source === id) return;
    const rows = inventory();
    const from = rows.get(source);
    const to = rows.get(id);
    if (!from || !to || repeated?.has(source) || repeated?.has(id) ||
        (from.workspace_path ?? local) !== local || (to.workspace_path ?? local) !== local ||
        from.created_at !== board.activeSession.created_at) return;
    return to.created_at;
  }

  let suggestions: HomeSession[] | undefined;
  return {
    /** The app updates these sources immutably. Visibility is checked
     * independently against the live and stored choices on every action. */
    sameSources(next: typeof board, home: typeof overview) {
      return next.workspacePath === local && next.sessions === board.sessions &&
        next.activeSession === board.activeSession && home === overview;
    },
    get(id: string): SessionLinkTarget | undefined {
      const row = inventory().get(id);
      return row ? { id, title: row.title, workspacePath: row.workspace_path ?? local } : undefined;
    },
    unresolved(id: string) {
      return !inventory().has(id);
    },
    owner(id: string) {
      const row = inventory().get(id);
      return row && { workspace: row.workspace_path ?? local, createdAt: row.created_at };
    },
    sibling,
    /** Previews have no owner lookup fallback. A rendered token alone is
     * insufficient evidence for revealing another chat's metadata. */
    preview(id: string) {
      if (!active || !sibling(id, active, local)) return;
      const row = inventory().get(id);
      const title = copyableSessionTitle(row?.title);
      if (!row || !title || mayContainSessionId(title) || /@session:/i.test(title)) return;
      return {
        title, hint: sessionLinkTitle(id, { title, workspacePath: local }),
        updated: Number.isSafeInteger(row.updated_at) && row.updated_at >= row.created_at ? row.updated_at : null,
      };
    },
    suggestions() {
      if (suggestions) return suggestions;
      const newest: MentionRow[] = [];
      for (const [id, row] of inventory()) {
        if (row && id !== active) insertBest(newest, row, MAX_MENTION_SESSIONS, compareHomeSessions);
      }
      // The board may contain thousands of rows. Copy only the chosen rows.
      suggestions = newest.map((row) => ({ ...row, workspace_path: row.workspace_path ?? local }));
      return suggestions;
    },
  };
}

/** Muted row metadata for a Sessions popup row: `project · relative time`. */
export function sessionMentionMeta(
  session: Pick<HomeSession, 'workspace_path' | 'updated_at'>,
  nowMs: number = Date.now(),
): string {
  return `${homeSessionProject(session)} · ${formatRelativeTime(session.updated_at, nowMs)}`;
}

export interface MentionSessionFilter {
  /** Ids hidden during the 8 s undoable-delete window (never offered). */
  pendingDeletedIds?: readonly string[];
  /** Active thread — not a useful mention target, so it is omitted. */
  activeSessionId?: string | null;
}

/**
 * Sessions offered in the composer's `@` popup Sessions group: recent
 * top-level threads across every visible project (newest first), with
 * archived, hidden, pending-delete and the active thread omitted — the same
 * overlay convention as Home and the command palette. Subagent children and
 * malformed ids are never offered; the list is bounded to
 * [`MAX_MENTION_SESSIONS`].
 */
export function selectMentionSessions(
  sessions: readonly HomeSession[],
  state: Pick<SessionUiState, 'archived' | 'hidden'>,
  options: MentionSessionFilter = {},
): HomeSession[] {
  const omitted = new Set([...state.archived, ...state.hidden, ...(options.pendingDeletedIds ?? [])]
    .map((id) => id.toLowerCase()));
  if (options.activeSessionId) omitted.add(options.activeSessionId.toLowerCase());
  const result: HomeSession[] = [];
  for (const [id, row] of distinctRoots(sessions)) {
    if (row && !omitted.has(id)) insertBest(result, row, MAX_MENTION_SESSIONS, compareHomeSessions);
  }
  return result;
}

function subsequenceIndices(needle: string, haystack: string): number[] | null {
  if (needle.length === 0) return [];
  const indices: number[] = [];
  let from = 0;
  for (const char of needle) {
    const found = haystack.indexOf(char, from);
    if (found < 0) return null;
    indices.push(found);
    from = found + 1;
  }
  return indices;
}

interface FieldWeights {
  exact: number;
  prefix: number;
  substring: number;
}

function fieldScore(haystack: string, needle: string, weights: FieldWeights): number | null {
  if (haystack.length === 0) return null;
  if (haystack === needle) return weights.exact;
  if (haystack.startsWith(needle)) {
    return weights.prefix - Math.min(haystack.length - needle.length, 40);
  }
  const at = haystack.indexOf(needle);
  if (at >= 0) {
    return (
      weights.substring - Math.min(at, 40) * 4 - Math.min(haystack.length - needle.length, 40)
    );
  }
  const indices = subsequenceIndices(needle, haystack);
  if (!indices) return null;
  let gaps = 0;
  for (let index = 1; index < indices.length; index += 1) {
    gaps += indices[index] - indices[index - 1] - 1;
  }
  return (
    300 -
    gaps * 4 -
    Math.min(indices[0] ?? 0, 20) * 2 -
    Math.min(haystack.length - needle.length, 40)
  );
}

function sessionScore(session: HomeSession, needle: string): number | null {
  const id = session.id.toLowerCase();
  const title = homeSessionTitle(session).toLowerCase();
  const project = homeSessionProject(session).toLowerCase();
  const scores = [
    fieldScore(id, needle, { exact: 1400, prefix: 1100, substring: 800 }),
    fieldScore(title, needle, { exact: 1200, prefix: 1000, substring: 760 }),
    fieldScore(project, needle, { exact: 900, prefix: 760, substring: 560 }),
  ].filter((score): score is number => score !== null);
  return scores.length > 0 ? Math.max(...scores) : null;
}

/**
 * Filter and rank mentionable sessions for an `@` query: case-insensitive
 * matches on title, project basename and session id (exact → prefix →
 * substring → subsequence), id and title matches outranking the project;
 * a leading `session:` (from typing `@session:…`) is ignored. Empty queries
 * keep the host's newest-first order; results are capped at `limit` (default
 * [`MAX_SESSION_ITEMS`]).
 */
export function filterMentionSessions(
  sessions: readonly HomeSession[],
  query: string,
  limit: number = MAX_SESSION_ITEMS,
): HomeSession[] {
  const cap = Math.trunc(limit);
  if (!(cap > 0)) return [];
  const exact = sessionQueryId(query) ?? parseSessionMention(query);
  if (exact) {
    // A copied token identifies a chat, never another row's title or folder.
    // Suggestions are already scoped and deduplicated by the directory.
    const matches = sessions.filter(row => normalizeSessionId(row.id) === exact);
    const row = matches[0];
    return matches.length === 1 && row?.id === exact && row.parent_id === null &&
      exact !== '00000000-0000-0000-0000-000000000000' && validAccessWorkspace(row.workspace_path) &&
      Number.isSafeInteger(row.created_at) && row.created_at > 0 ? matches : [];
  }
  let needle = query.trim().toLowerCase();
  if (needle.startsWith('@')) needle = needle.slice(1);
  if (needle.startsWith(SESSION_MENTION_TARGET_PREFIX)) {
    needle = needle.slice(SESSION_MENTION_TARGET_PREFIX.length);
  }
  needle = needle.trim();
  type Ranked = { session: HomeSession; score: number };
  const ranked: Ranked[] = [];
  const compare = (a: Ranked, b: Ranked) => b.score - a.score || compareHomeSessions(a.session, b.session);
  for (const session of distinctRoots(sessions).values()) {
    if (!session) continue;
    const score = needle ? sessionScore(session, needle) : 0;
    if (score !== null) insertBest(ranked, { session, score }, cap, compare);
  }
  return ranked.map(({ session }) => session);
}
