// Session-list shaping for the left rail.
//
// The Rust host returns every session of the active workspace newest-first,
// including subagent child sessions (`parent_id` set). The rail keeps the
// newest-first order for top-level threads and nests each child directly under
// its parent with a branch marker.

import type { SessionDto } from '../contract';

export interface SessionRow {
  session: SessionDto;
  /** 0 for a top-level thread, 1 for a nested subagent child session. */
  depth: 0 | 1;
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
 * subagent child sessions (also newest first). Orphans whose parent is not in
 * the list stay top-level so no session can disappear.
 */
export function layoutSessions(sessions: readonly SessionDto[]): SessionRow[] {
  const sorted = sortSessionsNewestFirst(sessions);
  const byId = new Map(sorted.map((session) => [session.id, session]));
  const children = new Map<string, SessionDto[]>();
  const topLevel: SessionDto[] = [];
  for (const session of sorted) {
    if (session.parent_id && byId.has(session.parent_id)) {
      const list = children.get(session.parent_id) ?? [];
      list.push(session);
      children.set(session.parent_id, list);
    } else {
      topLevel.push(session);
    }
  }
  const rows: SessionRow[] = [];
  for (const session of topLevel) {
    rows.push({ session, depth: 0, isChild: false });
    for (const child of children.get(session.id) ?? []) {
      rows.push({ session: child, depth: 1, isChild: true });
    }
  }
  return rows;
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
 * either its own title or its parent's title matches, so a matching parent
 * keeps its nested children visible ("preserve nesting"). Rows are returned in
 * their original order with their original depth; an empty query keeps every
 * row and a query with no title hits returns an empty list.
 */
export function filterSessionRows(rows: readonly SessionRow[], query: string): SessionRow[] {
  const needle = query.trim().toLowerCase();
  if (needle.length === 0) return [...rows];
  const byId = new Map(rows.map((row) => [row.session.id, row]));
  return rows.filter((row) => {
    if (sessionTitle(row.session).toLowerCase().includes(needle)) return true;
    if (!row.isChild || !row.session.parent_id) return false;
    const parent = byId.get(row.session.parent_id);
    return (
      parent !== undefined && sessionTitle(parent.session).toLowerCase().includes(needle)
    );
  });
}

/** Insert or replace a session in the list, keeping newest-first order. */
export function upsertSession(
  sessions: readonly SessionDto[],
  session: SessionDto,
): SessionDto[] {
  const without = sessions.filter((entry) => entry.id !== session.id);
  return sortSessionsNewestFirst([...without, session]);
}
