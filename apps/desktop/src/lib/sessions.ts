// Session-list shaping for the left rail.
//
// The Rust host returns every session of the active workspace newest-first,
// including subagent child sessions (`parent_id` set). The rail keeps the
// newest-first order for top-level threads and nests each child directly under
// its parent with a branch marker.

import type { SessionDto } from '../contract';
import { orderPinnedFirst } from './sessionState';
import { sessionDescendants, sessionRoots } from './sessionTree';

export interface SessionRow {
  session: SessionDto;
  /** Visual depth. An orphan stays visible at depth zero and remains a worker. */
  depth: number;
  /** Null when the complete ancestor chain cannot be verified. */
  rootId?: string | null;
  isChild: boolean;
}

/** Newest first by `updated_at`, then `created_at`, then id (stable). */
export function sortSessionsNewestFirst(sessions: readonly SessionDto[]): SessionDto[] {
  return [...sessions].sort((a, b) => {
    if (b.updated_at !== a.updated_at) {
      return b.updated_at - a.updated_at;
    }
    if (b.created_at !== a.created_at) {
      return b.created_at - a.created_at;
    }
    return a.id.localeCompare(b.id);
  });
}

/**
 * Build the rail rows: top-level threads newest first, each followed by its
 * subagent child sessions (also newest first). Pinned top-level threads (T20)
 * come first in the same newest-first order; pinned children are ignored.
 * Orphans whose parent is not in the list stay top-level so no session can
 * disappear.
 */
export function layoutSessions(
  sessions: readonly SessionDto[],
  pinned: readonly string[] = [],
): SessionRow[] {
  const roots = sessionRoots(sessions);
  const byId = new Map<string, SessionDto>();
  for (const session of sortSessionsNewestFirst(sessions)) {
    const previous = byId.get(session.id);
    // A conflicting worker row must never turn into an editable primary.
    if (!previous || (previous.parent_id === null && session.parent_id !== null)) byId.set(session.id, session);
  }
  const children = new Map<string, SessionDto[]>();
  const topLevel: SessionDto[] = [];
  const pinnedRoots = pinned.filter((id) => byId.get(id)?.parent_id === null);
  for (const session of orderPinnedFirst([...byId.values()], pinnedRoots)) {
    if (session.parent_id && byId.has(session.parent_id) && roots.get(session.id)) {
      const list = children.get(session.parent_id) ?? [];
      list.push(session);
      children.set(session.parent_id, list);
    } else {
      topLevel.push(session);
    }
  }
  const rows: SessionRow[] = [];
  const stack = topLevel.reverse().map((session) => ({ session, depth: 0 }));
  while (stack.length) {
    const { session, depth } = stack.pop()!;
    rows.push({ session, depth, isChild: session.parent_id !== null, rootId: roots.get(session.id) ?? null });
    const nested = children.get(session.id) ?? [];
    for (let i = nested.length - 1; i >= 0; i--) stack.push({ session: nested[i]!, depth: depth + 1 });
  }
  return rows;
}

/**
 * Adjacent top-level session in display order (newest first) for the
 * `Alt+Up` / `Alt+Down` previous/next shortcuts.
 *
 * `previous` moves up the rail (towards newer threads), `next` moves down.
 * Subagent children are skipped (they are opened from their parent's thread);
 * a missing active session falls back to the newest top-level thread, and
 * moving past either end returns `null` (no wrap-around).
 */
export function adjacentSessionId(
  sessions: readonly SessionDto[],
  activeId: string | null,
  direction: 'previous' | 'next',
  pinned: readonly string[] = [],
): string | null {
  const topLevel = orderPinnedFirst(
    sortSessionsNewestFirst(sessions).filter((session) => session.parent_id === null),
    pinned,
  );
  if (topLevel.length === 0) {
    return null;
  }
  const index = activeId === null ? -1 : topLevel.findIndex((session) => session.id === activeId);
  if (index < 0) {
    return topLevel[0]?.id ?? null;
  }
  const nextIndex = direction === 'previous' ? index - 1 : index + 1;
  return nextIndex >= 0 && nextIndex < topLevel.length
    ? (topLevel[nextIndex]?.id ?? null)
    : null;
}

/**
 * `rootId` plus every descendant session id (T31). The host's `ON DELETE
 * CASCADE` removes the whole tree, so pending-delete hiding, tab pruning, queue
 * cleanup and overlay cleanup all use the same transitive set.
 */
export function sessionSubtreeIds(
  sessions: readonly Pick<SessionDto, 'id' | 'parent_id'>[],
  rootId: string,
): string[] {
  return [...sessionDescendants(sessions, [rootId])];
}

/**
 * The top-level thread the host activates when the current session is deleted:
 * the newest remaining top-level thread (same order as `delete_session`), or
 * `null` when none remain. `excludedIds` drops the target tree and any other
 * pending-deleted threads.
 */
export function fallbackSessionId(
  sessions: readonly SessionDto[],
  excludedIds: readonly string[] = [],
): string | null {
  const excluded = new Set(excludedIds);
  return (
    sortSessionsNewestFirst(
      sessions.filter((session) => session.parent_id === null && !excluded.has(session.id)),
    )[0]?.id ?? null
  );
}

/** Maximum session-title length, matching the host's `rename_session` limit. */
export const SESSION_TITLE_MAX_CHARS = 120;

/**
 * Client-side validation for the Rename session dialog: trimmed non-empty,
 * at most 120 Unicode code points (matching the Rust `chars().count()` check).
 * Returns a user-facing error message, or `null` when the title is valid.
 */
export function validateSessionTitle(raw: string): string | null {
  const title = raw.trim();
  if (title.length === 0) {
    return 'Session title cannot be empty.';
  }
  if (Array.from(title).length > SESSION_TITLE_MAX_CHARS) {
    return `Session title must be ${SESSION_TITLE_MAX_CHARS} characters or fewer.`;
  }
  return null;
}

/** Display title: backend leaves it empty until the detached titler lands. */
export function sessionTitle(session: Pick<SessionDto, 'title'> | null | undefined): string {
  const title = session?.title?.trim();
  return title && title.length > 0 ? title : 'Untitled';
}

/**
 * Filter laid-out session rows by a title query (trimmed, case-insensitive).
 *
 * A top-level thread matches on its own title. A subagent child matches when
 * either its own title or any ancestor's title matches, so a matching parent
 * keeps its nested children visible ("preserve nesting"). Rows are returned in
 * their original order with their original depth; an empty query keeps every
 * row and a query with no title hits returns an empty list.
 */
export function filterSessionRows(rows: readonly SessionRow[], query: string): SessionRow[] {
  const needle = query.trim().toLowerCase();
  if (needle.length === 0) return [...rows];
  const sessions = rows.map((row) => row.session);
  const matches = sessions.filter((session) => sessionTitle(session).toLowerCase().includes(needle));
  const visible = sessionDescendants(sessions, matches.map((session) => session.id));
  return rows.filter((row) => visible.has(row.session.id));
}

/** Insert or replace a session in the list, keeping newest-first order. */
export function upsertSession(
  sessions: readonly SessionDto[],
  session: SessionDto,
): SessionDto[] {
  const without = sessions.filter((entry) => entry.id !== session.id);
  return sortSessionsNewestFirst([...without, session]);
}
