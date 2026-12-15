import { describe, expect, it } from 'vitest';
import type { SessionDto } from '../contract';
import {
  layoutSessions,
  sessionTitle,
  sortSessionsNewestFirst,
  upsertSession,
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
