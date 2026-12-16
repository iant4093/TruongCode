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

import type { HomeSession } from '../contract';
import { formatRelativeTime, truncate } from './format';
import { homeSessionProject, homeSessionTitle, sortHomeSessions } from './home';
import type { SessionUiState } from './sessionState';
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
const SESSION_ID_PATTERN =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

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
  if (typeof text !== 'string' || text.length === 0) return [];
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
  const clean = typeof title === 'string' ? truncate(title, SESSION_LINK_LABEL_MAX_CHARS) : '';
  return clean.length > 0 ? clean : `Session ${shortSessionId(id)}`;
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
  const archived = new Set(state.archived);
  const hidden = new Set(state.hidden);
  const pending = new Set(options.pendingDeletedIds ?? []);
  const active = options.activeSessionId ?? null;
  return sortHomeSessions(sessions)
    .filter(
      (session) =>
        session.parent_id === null &&
        session.id !== active &&
        isMentionableSessionId(session.id) &&
        !archived.has(session.id) &&
        !hidden.has(session.id) &&
        !pending.has(session.id),
    )
    .slice(0, MAX_MENTION_SESSIONS);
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
  if (limit <= 0) return [];
  const ordered = sortHomeSessions(
    sessions.filter(
      (session) => session.parent_id === null && isMentionableSessionId(session.id),
    ),
  );
  let needle = query.trim().toLowerCase();
  if (needle.startsWith('@')) needle = needle.slice(1);
  if (needle.startsWith(SESSION_MENTION_TARGET_PREFIX)) {
    needle = needle.slice(SESSION_MENTION_TARGET_PREFIX.length);
  }
  needle = needle.trim();
  if (needle.length === 0) return ordered.slice(0, Math.trunc(limit));
  const ranked: Array<{ session: HomeSession; score: number; index: number }> = [];
  ordered.forEach((session, index) => {
    const score = sessionScore(session, needle);
    if (score !== null) ranked.push({ session, score, index });
  });
  ranked.sort((left, right) => right.score - left.score || left.index - right.index);
  return ranked.slice(0, Math.trunc(limit)).map((entry) => entry.session);
}
