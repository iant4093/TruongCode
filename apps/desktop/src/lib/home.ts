// Pure helpers for the Home overview and global Search sessions view (T5.1):
// local-day grouping for recent sessions, newest-first ordering, title search
// across projects and row labels. No DOM or Tauri access.

import type { HomeSession, ProjectDto, SessionDto } from '../contract';
import { formatRelativeTime } from './format';
import { orderPinnedFirst } from './sessionState';
import { workspaceBasename } from './view';

/** Native Home metadata page size, independent of full-text search. */
export const HOME_SESSION_LIMIT = 200;

/** Count primary sessions before the UI hides empty rows or adds older pins.
 * Exactly one full page can still be the complete history. */
export function hasOlderSessions(projects: readonly Pick<ProjectDto, 'session_count'>[]): boolean {
  let total = 0;
  for (const { session_count } of projects) {
    total += session_count;
    if (total > HOME_SESSION_LIMIT) return true;
  }
  return false;
}

export interface HomeSessionGroup {
  key: 'today' | 'older';
  label: string;
  sessions: HomeSession[];
}

/** Session display title: the host leaves titles empty until the titler lands. */
export function homeSessionTitle(session: Pick<HomeSession, 'title'>): string {
  const title = session.title.trim();
  return title.length > 0 ? title : 'Untitled';
}

/** Project display name for a cross-workspace session row. */
export function homeSessionProject(session: Pick<HomeSession, 'workspace_path'>): string {
  return workspaceBasename(session.workspace_path);
}

/**
 * Drop the cross-workspace `workspace_path` back to the board `SessionDto`
 * shape: the sidebar/session menu reuse the board row contract for overview
 * rows that are not part of the active workspace (T62).
 */
export function homeSessionToDto(session: HomeSession): SessionDto {
  return {
    id: session.id,
    parent_id: session.parent_id,
    title: session.title,
    mode: session.mode,
    model_id: session.model_id,
    created_at: session.created_at,
    updated_at: session.updated_at,
  };
}

/** Local midnight (ms) for the day containing `nowMs`. */
export function startOfLocalDay(nowMs: number): number {
  const date = new Date(nowMs);
  date.setHours(0, 0, 0, 0);
  return date.getTime();
}

/** Newest first: `updated_at` desc, then `created_at` desc, then id. */
export function compareHomeSessions(left: SessionDto, right: SessionDto) {
  return right.updated_at - left.updated_at || right.created_at - left.created_at || left.id.localeCompare(right.id);
}

export function sortHomeSessions(sessions: readonly HomeSession[]): HomeSession[] {
  return [...sessions].sort(compareHomeSessions);
}

/**
 * Group recent top-level sessions into OpenCode-style `Today` / `Older`
 * buckets, each capped at `perGroupLimit` (default 8). Only top-level rows
 * (`parent_id === null`) are included; groups are always returned in order,
 * possibly empty, so the view can decide whether to render a heading.
 * Pinned threads (T20) sort first within each group, otherwise newest first.
 */
export function groupSessionRecents(
  sessions: readonly HomeSession[],
  nowMs: number = Date.now(),
  perGroupLimit: number = 8,
  pinned: readonly string[] = [],
): HomeSessionGroup[] {
  const limit = Math.max(0, Math.trunc(perGroupLimit));
  const dayStart = startOfLocalDay(nowMs);
  const topLevel = orderPinnedFirst(
    sortHomeSessions(sessions.filter((session) => session.parent_id === null)),
    pinned,
  );
  const today: HomeSession[] = [];
  const older: HomeSession[] = [];
  for (const session of topLevel) {
    if (session.updated_at >= dayStart) {
      if (today.length < limit) today.push(session);
    } else if (older.length < limit) {
      older.push(session);
    }
  }
  return [
    { key: 'today', label: 'Today', sessions: today },
    { key: 'older', label: 'Older', sessions: older },
  ];
}

/**
 * Global title search across every project: trimmed, case-insensitive title
 * substring match, newest first. An empty query returns every session in
 * newest-first order (the Search view shows that as its recent list). Pinned
 * threads sort first; callers filter out archived sessions before searching.
 */
export function searchHomeSessions(
  sessions: readonly HomeSession[],
  query: string,
  pinned: readonly string[] = [],
): HomeSession[] {
  const needle = query.trim().toLowerCase();
  const matches = needle
    ? sessions.filter((session) => homeSessionTitle(session).toLowerCase().includes(needle))
    : [...sessions];
  matches.sort(compareHomeSessions);
  return pinned.length ? orderPinnedFirst(matches, pinned) : matches;
}

/** `project · 5m ago` row meta for Home/Search session rows. */
export function homeSessionMeta(
  session: Pick<HomeSession, 'workspace_path' | 'updated_at'>,
  nowMs: number = Date.now(),
): string {
  return `${homeSessionProject(session)} · ${formatRelativeTime(session.updated_at, nowMs)}`;
}
