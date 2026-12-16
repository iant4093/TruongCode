import { describe, expect, it } from 'vitest';
import type { SessionDto } from '../contract';
import {
  SESSION_TITLE_MAX_CHARS,
  adjacentSessionId,
  fallbackSessionId,
  filterSessionRows,
  layoutSessions,
  sessionSubtreeIds,
  sessionTitle,
  sortSessionsNewestFirst,
  upsertSession,
  validateSessionTitle,
} from '../lib/sessions';
import { CHILD_SESSION_ID, SESSION_ID, SESSION_ID_2, session } from './fixtures';

function make(
  id: string,
  options: { parent?: string | null; updated?: number; created?: number; title?: string } = {},
): SessionDto {
  return session({
    id,
    parent_id: options.parent ?? null,
    title: options.title ?? `thread ${id.slice(0, 4)}`,
    created_at: options.created ?? 1_000,
    updated_at: options.updated ?? 2_000,
  });
}

describe('session ordering', () => {
  it('sorts newest-first by updated_at, then created_at, then id', () => {
    const older = make('a', { updated: 100, created: 100 });
    const newer = make('b', { updated: 300, created: 100 });
    const tie = make('c', { updated: 300, created: 200 });
    expect(sortSessionsNewestFirst([older, newer, tie]).map((entry) => entry.id)).toEqual([
      'c',
      'b',
      'a',
    ]);
  });

  it('nests child sessions under their parent with a depth marker', () => {
    const parent = make(SESSION_ID, { updated: 500, title: 'Parent thread' });
    const childOld = make(CHILD_SESSION_ID, { parent: SESSION_ID, updated: 200, title: '' });
    const other = make(SESSION_ID_2, { updated: 400, title: 'Other thread' });

    const rows = layoutSessions([childOld, parent, other]);
    expect(rows.map((row) => [row.session.id, row.depth, row.isChild])).toEqual([
      [SESSION_ID, 0, false],
      [CHILD_SESSION_ID, 1, true],
      [SESSION_ID_2, 0, false],
    ]);
  });

  it('keeps orphaned child sessions visible at the top level', () => {
    const orphan = make('orphan', { parent: 'missing-parent', updated: 700 });
    const parent = make('parent', { updated: 600 });
    const rows = layoutSessions([orphan, parent]);
    expect(rows.map((row) => [row.session.id, row.depth])).toEqual([
      ['orphan', 0],
      ['parent', 0],
    ]);
  });

  it('nests multiple children newest-first', () => {
    const parent = make('parent', { updated: 900 });
    const childA = make('child-a', { parent: 'parent', updated: 100 });
    const childB = make('child-b', { parent: 'parent', updated: 800 });
    const rows = layoutSessions([childA, parent, childB]);
    expect(rows.map((row) => row.session.id)).toEqual(['parent', 'child-b', 'child-a']);
  });

  it('never drops duplicate-free sessions when laying out', () => {
    const sessions = ['a', 'b', 'c', 'd'].map((id, index) => make(id, { updated: 100 + index }));
    const rows = layoutSessions(sessions);
    expect(rows).toHaveLength(4);
    expect(new Set(rows.map((row) => row.session.id)).size).toBe(4);
  });

  it('pins top-level threads first while keeping children nested under their parent (T20)', () => {
    const parentA = make('parent-a', { updated: 500 });
    const childA = make('child-a', { parent: 'parent-a', updated: 100 });
    const parentB = make('parent-b', { updated: 400 });
    const parentC = make('parent-c', { updated: 300 });
    const rows = layoutSessions([parentA, parentB, parentC, childA], ['parent-c', 'child-a']);
    expect(rows.map((row) => row.session.id)).toEqual([
      'parent-c',
      'parent-a',
      'child-a',
      'parent-b',
    ]);
    expect(rows.map((row) => row.depth)).toEqual([0, 0, 1, 0]);
    // Without pinned ids the original newest-first layout is unchanged.
    expect(layoutSessions([parentA, parentB, parentC, childA]).map((row) => row.session.id)).toEqual([
      'parent-a',
      'child-a',
      'parent-b',
      'parent-c',
    ]);
  });
});

describe('session helpers', () => {
  it('shows "Untitled" until the detached titler sets a title', () => {
    expect(sessionTitle({ title: '' })).toBe('Untitled');
    expect(sessionTitle({ title: '   ' })).toBe('Untitled');
    expect(sessionTitle({ title: '  Fix tests  ' })).toBe('Fix tests');
    expect(sessionTitle(null)).toBe('Untitled');
  });

  it('upserts and re-sorts a session list', () => {
    const first = make('a', { updated: 100 });
    const second = make('b', { updated: 200 });
    expect(upsertSession([second, first], make('a', { updated: 300 })).map((s) => s.id)).toEqual([
      'a',
      'b',
    ]);
    expect(upsertSession([first], make('c', { updated: 50 })).map((s) => s.id)).toEqual([
      'a',
      'c',
    ]);
    expect(upsertSession([first], first)).toHaveLength(1);
  });
});

describe('filterSessionRows (session search)', () => {
  const parent = make('parent', { updated: 900, title: 'Refactor the auth store' });
  const childA = make('child-a', {
    parent: 'parent',
    updated: 800,
    title: 'Subagent: inspect the auth tests',
  });
  const childB = make('child-b', { parent: 'parent', updated: 700, title: 'Run the test suite' });
  const other = make('other', { updated: 600, title: 'Draft release notes' });
  const rows = layoutSessions([parent, childA, childB, other]);

  it('keeps every row in layout order for an empty or whitespace-only query', () => {
    expect(rows.map((row) => row.session.id)).toEqual([
      'parent',
      'child-a',
      'child-b',
      'other',
    ]);
    expect(filterSessionRows(rows, '').map((row) => row.session.id)).toEqual([
      'parent',
      'child-a',
      'child-b',
      'other',
    ]);
    expect(filterSessionRows(rows, '   ').map((row) => row.session.id)).toEqual([
      'parent',
      'child-a',
      'child-b',
      'other',
    ]);
    // Pure: a fresh array with the same row objects, never the source array.
    expect(filterSessionRows(rows, '')).not.toBe(rows);
    expect(filterSessionRows(rows, '')[0]).toBe(rows[0]);
  });

  it('matches titles case-insensitively after trimming the query', () => {
    expect(filterSessionRows(rows, 'AUTH').map((row) => row.session.id)).toEqual([
      'parent',
      'child-a',
      'child-b',
    ]);
    expect(filterSessionRows(rows, '  release NOTES  ').map((row) => row.session.id)).toEqual([
      'other',
    ]);
  });

  it("keeps a matching parent's nested children visible", () => {
    expect(
      filterSessionRows(rows, 'auth').map((row) => [row.session.id, row.isChild, row.depth]),
    ).toEqual([
      ['parent', false, 0],
      ['child-a', true, 1],
      ['child-b', true, 1],
    ]);
  });

  it('includes a child whose own title matches even when its parent does not', () => {
    const result = filterSessionRows(rows, 'subagent');
    expect(result.map((row) => row.session.id)).toEqual(['child-a']);
    expect(result[0]).toMatchObject({ isChild: true, depth: 1 });
  });

  it('keeps matching children in their nested order when the parent does not match', () => {
    const result = filterSessionRows(rows, 'test');
    expect(result.map((row) => row.session.id)).toEqual(['child-a', 'child-b']);
    expect(result.every((row) => row.isChild && row.depth === 1)).toBe(true);
  });

  it('returns an empty list when no title matches', () => {
    expect(filterSessionRows(rows, 'zzz-no-such-thread')).toEqual([]);
    expect(filterSessionRows(rows, 'other parent title')).toEqual([]);
  });

  it('matches untitled sessions by their "Untitled" display title', () => {
    const untitled = make('untitled', { title: '' });
    expect(
      filterSessionRows(layoutSessions([untitled, other]), 'untitled').map(
        (row) => row.session.id,
      ),
    ).toEqual(['untitled']);
  });

  it('does not reorder or mutate the source rows', () => {
    const before = rows.map((row) => row.session.id);
    const result = filterSessionRows(rows, 'refactor');
    expect(result.map((row) => row.session.id)).toEqual(['parent', 'child-a', 'child-b']);
    expect(rows.map((row) => row.session.id)).toEqual(before);
  });
});

describe('adjacentSessionId (Alt+Up / Alt+Down)', () => {
  const make = (id: string, updatedAt: number, parentId: string | null = null) => ({
    id,
    parent_id: parentId,
    title: id,
    mode: 'build' as const,
    model_id: 'muse-ember-1.1',
    created_at: updatedAt - 10,
    updated_at: updatedAt,
  });
  // Display order newest first: newest, middle, oldest (+ a child of newest).
  const sessions = [
    make('oldest', 100),
    make('middle', 200),
    make('child', 999, 'newest'),
    make('newest', 300),
  ];

  it('moves previous (up) and next (down) through top-level sessions', () => {
    expect(adjacentSessionId(sessions, 'middle', 'previous')).toBe('newest');
    expect(adjacentSessionId(sessions, 'middle', 'next')).toBe('oldest');
    expect(adjacentSessionId(sessions, 'newest', 'next')).toBe('middle');
    expect(adjacentSessionId(sessions, 'oldest', 'previous')).toBe('middle');
  });

  it('skips subagent children and returns null at either end (no wrap)', () => {
    expect(adjacentSessionId(sessions, 'newest', 'previous')).toBeNull();
    expect(adjacentSessionId(sessions, 'oldest', 'next')).toBeNull();
    expect(adjacentSessionId(sessions, 'child', 'next')).toBe('newest');
  });

  it('starts from the newest top-level session when nothing (or a child) is active', () => {
    expect(adjacentSessionId(sessions, null, 'previous')).toBe('newest');
    expect(adjacentSessionId(sessions, null, 'next')).toBe('newest');
    expect(adjacentSessionId(sessions, 'unknown-id', 'previous')).toBe('newest');
  });

  it('returns null for an empty workspace or one with only children', () => {
    expect(adjacentSessionId([], 'x', 'next')).toBeNull();
    expect(adjacentSessionId([make('child', 5, 'missing-parent')], null, 'next')).toBeNull();
  });

  it('follows the pinned-first rail order when pinned ids are supplied (T20)', () => {
    // Pinned "oldest" moves to the top: oldest, newest, middle.
    expect(adjacentSessionId(sessions, 'oldest', 'next', ['oldest'])).toBe('newest');
    expect(adjacentSessionId(sessions, 'oldest', 'previous', ['oldest'])).toBeNull();
    expect(adjacentSessionId(sessions, 'newest', 'previous', ['oldest'])).toBe('oldest');
    expect(adjacentSessionId(sessions, 'newest', 'next', ['oldest'])).toBe('middle');
    expect(adjacentSessionId(sessions, 'middle', 'next', ['oldest'])).toBeNull();
    // Pinned children are ignored; without pins the newest-first order stays.
    expect(adjacentSessionId(sessions, null, 'next', ['child'])).toBe('newest');
    expect(adjacentSessionId(sessions, 'oldest', 'previous')).toBe('middle');
  });
});

describe('validateSessionTitle (rename dialog)', () => {
  it('accepts a trimmed non-empty title under the limit', () => {
    expect(validateSessionTitle('Fix the flaky auth tests')).toBeNull();
    expect(validateSessionTitle('  Harden the AgentRunner step counter  ')).toBeNull();
    expect(validateSessionTitle('é'.repeat(SESSION_TITLE_MAX_CHARS))).toBeNull();
    expect(SESSION_TITLE_MAX_CHARS).toBe(120);
  });

  it('rejects empty and whitespace-only titles', () => {
    expect(validateSessionTitle('')).toBe('Session title cannot be empty.');
    expect(validateSessionTitle('   \t ')).toBe('Session title cannot be empty.');
  });

  it('rejects titles longer than 120 characters (code points, not UTF-16 units)', () => {
    expect(validateSessionTitle('x'.repeat(SESSION_TITLE_MAX_CHARS + 1))).toBe(
      'Session title must be 120 characters or fewer.',
    );
    // 120 emoji are 240 UTF-16 units but 120 code points → accepted.
    expect(validateSessionTitle('😀'.repeat(SESSION_TITLE_MAX_CHARS))).toBeNull();
    expect(validateSessionTitle('😀'.repeat(SESSION_TITLE_MAX_CHARS + 1))).toBe(
      'Session title must be 120 characters or fewer.',
    );
    // Whitespace around an over-long title does not count toward the limit
    // once trimmed: 121 chars of content still fails after trimming.
    expect(validateSessionTitle(`  ${'a'.repeat(SESSION_TITLE_MAX_CHARS + 1)}  `)).toBe(
      'Session title must be 120 characters or fewer.',
    );
  });
});

describe('sessionSubtreeIds (T31 pending-delete / cleanup tree)', () => {
  const tree = [
    { id: 'root', parent_id: null },
    { id: 'child-1', parent_id: 'root' },
    { id: 'child-2', parent_id: 'root' },
    { id: 'grandchild', parent_id: 'child-1' },
    { id: 'other', parent_id: null },
    { id: 'other-child', parent_id: 'other' },
  ];

  it('returns the root plus every transitive descendant, root first', () => {
    expect(sessionSubtreeIds(tree, 'root')).toEqual(['root', 'child-1', 'child-2', 'grandchild']);
    expect(sessionSubtreeIds(tree, 'child-1')).toEqual(['child-1', 'grandchild']);
    expect(sessionSubtreeIds(tree, 'grandchild')).toEqual(['grandchild']);
    expect(sessionSubtreeIds(tree, 'missing')).toEqual(['missing']);
  });

  it('handles hostile cycles and duplicate parent links without looping', () => {
    const cyclic = [
      { id: 'a', parent_id: 'b' },
      { id: 'b', parent_id: 'a' },
      { id: 'c', parent_id: 'a' },
    ];
    // The cycle edge b→a is a valid child link, so b is included once; the
    // back-edge a→b is ignored because a was already seen.
    expect(sessionSubtreeIds(cyclic, 'a')).toEqual(['a', 'b', 'c']);
    expect(sessionSubtreeIds(cyclic, 'c')).toEqual(['c']);
    expect(sessionSubtreeIds([], 'x')).toEqual(['x']);
  });
});

describe('fallbackSessionId (T31 active-delete navigation)', () => {
  const makeSession = (id: string, updatedAt: number, parentId: string | null = null): SessionDto => {
    const base = session({ id });
    return {
      ...base,
      parent_id: parentId,
      updated_at: updatedAt,
      created_at: updatedAt,
    };
  };
  const sessions = [
    makeSession('old', 100),
    makeSession('new', 300),
    makeSession('mid', 200),
    makeSession('child-newest', 999, 'old'),
  ];

  it('returns the newest remaining top-level thread, matching the host fallback', () => {
    expect(fallbackSessionId(sessions)).toBe('new');
    expect(fallbackSessionId(sessions, ['new'])).toBe('mid');
    expect(fallbackSessionId(sessions, ['new', 'mid'])).toBe('old');
    // Children are never a fallback (the host activates top-level threads only).
    expect(fallbackSessionId(sessions, ['new', 'mid', 'old'])).toBeNull();
    expect(fallbackSessionId([], [])).toBeNull();
    expect(fallbackSessionId(sessions, ['child-newest'])).toBe('new');
  });
});
