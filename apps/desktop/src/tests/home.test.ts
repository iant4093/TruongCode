// Pure helpers behind the Home overview and global Search sessions view (T5.1):
// Today/Older grouping, newest-first ordering, cross-project title search and
// row labels. No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import type { HomeSession } from '../contract';
import {
  groupSessionRecents,
  hasOlderSessions,
  homeSessionMeta,
  homeSessionProject,
  homeSessionTitle,
  searchHomeSessions,
  sortHomeSessions,
  startOfLocalDay,
} from '../lib/home';

// Local-noon anchor so "today" / "older" never depends on the CI time zone.
const NOW = new Date(2026, 11, 15, 12, 0, 0).getTime();
const HOUR = 3_600_000;
const DAY = 86_400_000;

let seq = 0;
function session(overrides: Partial<HomeSession> = {}): HomeSession {
  seq += 1;
  return {
    id: `session-${seq}`,
    parent_id: null,
    title: `Thread ${seq}`,
    mode: 'build',
    model_id: 'muse-ember-1.1',
    workspace_path: '/Users/ian/projects/tc-work',
    created_at: NOW - 2 * DAY,
    updated_at: NOW - HOUR,
    ...overrides,
  };
}

it('counts primary project history before overlays and distinguishes an exactly full page', () => {
  const full = [{ session_count: 65 }, { session_count: 135 }];
  expect(hasOlderSessions([])).toBe(false);
  expect(hasOlderSessions(full)).toBe(false);
  expect(hasOlderSessions([...full, { session_count: 1 }])).toBe(true);
  expect(hasOlderSessions([{ session_count: 201 }])).toBe(true);
});

describe('homeSessionTitle / project / meta', () => {
  it('falls back to Untitled for empty or whitespace titles', () => {
    expect(homeSessionTitle({ title: '  Fix tests  ' })).toBe('Fix tests');
    expect(homeSessionTitle({ title: '' })).toBe('Untitled');
    expect(homeSessionTitle({ title: '   ' })).toBe('Untitled');
  });

  it('derives the project name from the workspace path', () => {
    expect(homeSessionProject({ workspace_path: '/Users/ian/projects/aurora' })).toBe('aurora');
    expect(homeSessionProject({ workspace_path: '/Users/ian/projects/aurora/' })).toBe('aurora');
  });

  it('labels rows with project + relative time', () => {
    expect(
      homeSessionMeta({ workspace_path: '/work/aurora', updated_at: NOW - 5 * 60_000 }, NOW),
    ).toBe('aurora · 5m ago');
  });
});

describe('startOfLocalDay', () => {
  it('returns local midnight for the given instant', () => {
    const midnight = startOfLocalDay(NOW);
    expect(new Date(midnight).getHours()).toBe(0);
    expect(new Date(midnight).getMinutes()).toBe(0);
    expect(new Date(midnight).getSeconds()).toBe(0);
    expect(midnight).toBeLessThanOrEqual(NOW);
    expect(midnight).toBeGreaterThan(NOW - DAY);
  });
});

describe('sortHomeSessions', () => {
  it('sorts newest updated first, then created, then id without mutating input', () => {
    const a = session({ id: 'a', updated_at: NOW - 10, created_at: NOW - 100 });
    const b = session({ id: 'b', updated_at: NOW - 10, created_at: NOW - 50 });
    const c = session({ id: 'c', updated_at: NOW - 5, created_at: NOW - 500 });
    const d = session({ id: 'd', updated_at: NOW - 10, created_at: NOW - 50 });
    const input = [a, b, c, d];
    const sorted = sortHomeSessions(input);
    expect(sorted.map((s) => s.id)).toEqual(['c', 'b', 'd', 'a']);
    expect(input.map((s) => s.id)).toEqual(['a', 'b', 'c', 'd']);
  });
});

describe('groupSessionRecents (Today / Older)', () => {
  it('splits top-level sessions into Today and Older, newest first in each', () => {
    const todayLate = session({ title: 'Today late', updated_at: NOW - 5 * 60_000 });
    const todayEarly = session({ title: 'Today early', updated_at: startOfLocalDay(NOW) + 60_000 });
    const yesterday = session({ title: 'Yesterday', updated_at: startOfLocalDay(NOW) - 60_000 });
    const lastWeek = session({ title: 'Last week', updated_at: NOW - 7 * DAY });
    const groups = groupSessionRecents([lastWeek, todayEarly, yesterday, todayLate], NOW, 8);
    expect(groups.map((g) => [g.key, g.label])).toEqual([
      ['today', 'Today'],
      ['older', 'Older'],
    ]);
    expect(groups[0]?.sessions.map((s) => s.title)).toEqual(['Today late', 'Today early']);
    expect(groups[1]?.sessions.map((s) => s.title)).toEqual(['Yesterday', 'Last week']);
  });

  it('caps each group at the per-group limit and never mutates the input', () => {
    const today = Array.from({ length: 12 }, (_, index) =>
      session({ title: `today-${index}`, updated_at: NOW - index * 60_000 }),
    );
    const older = Array.from({ length: 12 }, (_, index) =>
      session({ title: `older-${index}`, updated_at: NOW - DAY - index * 60_000 }),
    );
    const input = [...older, ...today];
    const groups = groupSessionRecents(input, NOW, 8);
    expect(groups[0]?.sessions).toHaveLength(8);
    expect(groups[1]?.sessions).toHaveLength(8);
    expect(groups[0]?.sessions[0]?.title).toBe('today-0');
    expect(groups[1]?.sessions[0]?.title).toBe('older-0');
    expect(input).toHaveLength(24);
  });

  it('excludes subagent child rows from the recents', () => {
    const parent = session({ title: 'Parent', updated_at: NOW - 60_000 });
    const child = session({
      title: 'Child',
      parent_id: parent.id,
      updated_at: NOW - 30_000,
    });
    const groups = groupSessionRecents([parent, child], NOW);
    expect(groups[0]?.sessions.map((s) => s.title)).toEqual(['Parent']);
    expect(groups[1]?.sessions).toEqual([]);
  });

  it('returns both empty groups for an empty list', () => {
    expect(groupSessionRecents([], NOW)).toEqual([
      { key: 'today', label: 'Today', sessions: [] },
      { key: 'older', label: 'Older', sessions: [] },
    ]);
  });

  it('sorts pinned threads first within each Today/Older group (T20)', () => {
    const todayNewest = session({ id: 'today-newest', title: 'Today newest', updated_at: NOW - 60_000 });
    const todayOlder = session({ id: 'today-older', title: 'Today older', updated_at: NOW - 2 * HOUR });
    const yesterday = session({
      id: 'yesterday',
      title: 'Yesterday',
      updated_at: startOfLocalDay(NOW) - 60_000,
    });
    const lastWeek = session({ id: 'last-week', title: 'Last week', updated_at: NOW - 7 * DAY });
    const groups = groupSessionRecents([lastWeek, yesterday, todayOlder, todayNewest], NOW, 8, [
      'today-older',
      'last-week',
    ]);
    expect(groups[0]?.sessions.map((s) => s.title)).toEqual(['Today older', 'Today newest']);
    expect(groups[1]?.sessions.map((s) => s.title)).toEqual(['Last week', 'Yesterday']);
    // Without pinned ids the original newest-first order is unchanged.
    expect(groupSessionRecents([todayNewest, todayOlder], NOW).map((g) => g.sessions[0]?.id)).toEqual([
      'today-newest',
      undefined,
    ]);
  });
});

describe('searchHomeSessions (global title search)', () => {
  const sessions = [
    session({ id: 'a', title: 'Refactor the session store', updated_at: NOW - 3 * HOUR, workspace_path: '/work/aurora' }),
    session({ id: 'b', title: 'Harden the AgentRunner step counter', updated_at: NOW - 60_000, workspace_path: '/work/tc-work' }),
    session({ id: 'c', title: 'Review the CI workflow', updated_at: NOW - 2 * HOUR, workspace_path: '/work/aurora' }),
    session({ id: 'd', title: 'SESSION store notes', updated_at: NOW - 5 * HOUR, workspace_path: '/work/other' }),
  ];

  it('matches titles case-insensitively across projects, newest first', () => {
    expect(searchHomeSessions(sessions, 'session').map((s) => s.id)).toEqual(['a', 'd']);
    expect(searchHomeSessions(sessions, '  SESSION  ').map((s) => s.id)).toEqual(['a', 'd']);
    expect(searchHomeSessions(sessions, 'workflow').map((s) => s.id)).toEqual(['c']);
  });

  it('returns every session newest first for an empty or whitespace query', () => {
    expect(searchHomeSessions(sessions, '').map((s) => s.id)).toEqual(['b', 'c', 'a', 'd']);
    expect(searchHomeSessions(sessions, '   ').map((s) => s.id)).toEqual(['b', 'c', 'a', 'd']);
  });

  it('matches display titles only (never project paths), with Untitled as the fallback title', () => {
    expect(searchHomeSessions(sessions, 'aurora')).toEqual([]);
    const untitled = [session({ id: 'u', title: '' })];
    expect(searchHomeSessions(untitled, 'untitled').map((s) => s.id)).toEqual(['u']);
    expect(searchHomeSessions(untitled, 'zzz')).toEqual([]);
    expect(searchHomeSessions(untitled, '')).toHaveLength(1);
  });

  it('returns an empty list when nothing matches', () => {
    expect(searchHomeSessions(sessions, 'zzz-no-match')).toEqual([]);
  });

  it('sorts pinned sessions first for empty and matching queries (T20)', () => {
    expect(searchHomeSessions(sessions, '', ['d']).map((s) => s.id)).toEqual([
      'd',
      'b',
      'c',
      'a',
    ]);
    expect(searchHomeSessions(sessions, 'session', ['d']).map((s) => s.id)).toEqual(['d', 'a']);
    // Without pins the newest-first order is untouched.
    expect(searchHomeSessions(sessions, '', []).map((s) => s.id)).toEqual(['b', 'c', 'a', 'd']);
  });
});
