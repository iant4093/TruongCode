import { describe, expect, it } from 'vitest';
import { permissionRootFor, rootSessionIdFor } from '../lib/accessMode';
import { resolveInboxWaitingSignals } from '../lib/inbox';
import { firstSelectableIndex, paletteEntryKey, paletteResults } from '../lib/palette';
import { emptySessionUiState, filterVisibleSessions } from '../lib/sessionState';
import { filterSessionRows, layoutSessions } from '../lib/sessions';
import { sessionRoots } from '../lib/sessionTree';
import { sameWorkerChoice, workerFamily, workerParentId } from '../lib/workerTranscript';
import { permissionSessionOwner, workspaceRequestFallback } from '../lib/workspaceAccess';
import { session } from './fixtures';

const root = session({ id: 'owner', title: 'Product', updated_at: 9 });
const alpha = session({ id: 'a', title: 'Analysis', parent_id: 'owner', updated_at: 6 });
const beta = session({ id: 'b', title: 'Search', parent_id: 'owner', updated_at: 5 });
const one = session({ id: 'one', title: 'Find files', parent_id: 'a', updated_at: 7 });
const two = session({ id: 'two', title: 'Trace', parent_id: 'a', updated_at: 8 });
const other = session({ id: 'other', title: 'Independent', updated_at: 10 });
const sessions = [other, one, beta, alpha, two, root];
const board = { activeSession: one, activeSessionId: one.id, sessions, workspacePath: '/work/demo' };
const ui = emptySessionUiState();
const running = new Set([two.id]);
const family = workerFamily(board, ui, [], running);

describe('nested worker trees', () => {
  it('lays out each branch once, respecting pinned primaries and stable newest-first siblings', () => {
    const rows = layoutSessions(sessions, [root.id, one.id]);
    expect(rows.map((r) => [r.session.id, r.depth, r.rootId, r.isChild])).toEqual([
      ['owner', 0, 'owner', false], ['a', 1, 'owner', true], ['two', 2, 'owner', true],
      ['one', 2, 'owner', true], ['b', 1, 'owner', true], ['other', 0, 'other', false],
    ]);
    const search = (q: string) => filterSessionRows(rows, q).map((row) => row.session.id);
    expect(search('product')).toEqual(['owner', 'a', 'two', 'one', 'b']);
    expect(search('analysis')).toEqual(['a', 'two', 'one']);
    expect(search('find')).toEqual(['one']);
  });

  it('follows every hidden, archived or pending ancestor, without exposing its children in the picker', () => {
    const hidden = { ...ui, hidden: [root.id] };
    const archived = { ...ui, archived: [alpha.id] };
    expect(filterVisibleSessions(sessions, hidden)).toEqual([other]);
    expect(filterVisibleSessions(sessions, archived)).toEqual([other, beta, root]);
    expect(filterVisibleSessions(sessions, hidden, one.id)).toEqual([other, one]);
    expect(filterVisibleSessions(sessions, ui, one.id, [root.id])).toEqual([other]);
    expect(workerFamily(board, hidden, [], running).rows).toHaveLength(0);
    expect(workerFamily(board, archived, [], running).rows).toHaveLength(0);
    expect(workerFamily(board, ui, [alpha.id], running).rows).toHaveLength(0);
    expect(workerFamily(board, { ...ui, hidden: [beta.id] }, [], running).rows.map((row) => row.id))
      .toEqual(['owner', 'a', 'two', 'one']);
  });

  it('keeps the immediate parent, writable root and wraparound siblings distinct', () => {
    expect(workerParentId(board)).toBe(alpha.id);
    expect(family.parent?.id).toBe(alpha.id);
    expect(family.root?.id).toBe(root.id);
    expect(family.previous?.id).toBe(two.id);
    expect(family.next?.id).toBe(two.id);
    expect(family.next?.running).toBe(true);
    expect(rootSessionIdFor(sessions, one.id)).toBe(root.id);
    expect(permissionRootFor(sessions, one.id, other.id, [root.id])).toBe(root.id);
    expect(permissionRootFor(sessions, one.id, other.id, [other.id])).toBeNull();
    expect(resolveInboxWaitingSignals({ sessions, runningSessionIds: [root.id, other.id],
      sources: [{ sessionId: one.id, kind: 'approval' }] })).toEqual([{ sessionId: root.id, kind: 'approval' }]);
  });

  it('isolates worker search from files, commands and recent sessions and skips the current transcript', () => {
    const search = (query: string) => paletteResults([], [{ ...other, workspace_path: '/private' }], query, [], [],
      { mode: 'workers', workers: family.rows });
    expect(search('').entries.map(paletteEntryKey)).toEqual([
      'worker:owner', 'worker:a', 'worker:two', 'worker:one', 'worker:b',
    ]);
    expect(search('ANALYSIS').entries.map(paletteEntryKey)).toEqual(['worker:a', 'worker:two', 'worker:one']);
    expect(firstSelectableIndex(search('Trace').entries)).toBe(0);
    expect(firstSelectableIndex(search('Find files').entries)).toBe(-1);
    expect(search('Independent').entries).toEqual([]);
    expect(search('/private').entries).toEqual([]);
    expect(search('>').entries).toEqual([]);
  });

  it('rejects stale workspace, source, parent, root and depth on a delayed choice', () => {
    const choice = family.parent!;
    expect(sameWorkerChoice(family, choice)).toBe(true);
    for (const patch of [{ workspace: '/other' }, { sourceId: two.id }, { parentId: null },
      { rootId: 'another' }, { depth: 9 }, { id: beta.id, parentId: one.id }]) {
      expect(sameWorkerChoice(family, { ...choice, ...patch })).toBe(false);
    }
    expect(sameWorkerChoice(family, family.rows.find((row) => row.id === one.id)!)).toBe(false);
  });

  it('keeps orphans, cycles and ambiguous rows readable once, with no inferred root or parent actions', () => {
    const orphan = { ...alpha, parent_id: 'missing' };
    for (const malformed of [
      [one, orphan], [one, { ...alpha, parent_id: one.id }],
      [one, alpha, root, orphan], [one, alpha, root, { ...one, parent_id: null }],
    ]) {
      const rows = layoutSessions(malformed);
      expect(rows.map((row) => row.session.id).sort()).toEqual([...new Set(malformed.map((row) => row.id))].sort());
      expect(rows.find((r) => r.session.id === one.id)).toMatchObject({ isChild: true, rootId: null });
      const stale = { ...board, sessions: malformed };
      expect(workerParentId(stale)).toBe(alpha.id);
      expect(workerFamily(stale, ui, [], running).rows).toEqual([]);
      expect(permissionRootFor(malformed, one.id, root.id, [root.id])).toBeNull();
      expect(rootSessionIdFor(malformed, one.id)).toBe(one.id);
    }
  });

  it('handles deeply imported chains without recursive layout or an arbitrary depth cutoff', () => {
    const long = Array.from({ length: 12000 }, (_, i) =>
      session({ id: String(i), parent_id: i ? String(i - 1) : null })).reverse();
    expect(sessionRoots(long).get('11999')).toBe('0');
    expect(layoutSessions(long).at(-1)).toMatchObject({ depth: 11999, rootId: '0' });
    expect(filterVisibleSessions(long, { ...ui, hidden: ['0'] })).toEqual([]);
  });
});

describe('nested worker permission ownership', () => {
  const here = '/work/demo';
  const there = 'D:/other';
  const request = { id: 'req', session_id: one.id, target: 'workspace edit' };
  const source = (workspacePath: string, rows: typeof sessions, activeSession: typeof root | null) =>
    ({ workspacePath, sessions: rows, activeSession });
  const hidden = (workspacePath: string, rows: typeof sessions, activeSession = root) =>
    new Map([[activeSession.id, { sessionId: activeSession.id, workspacePath,
      board: source(workspacePath, rows, activeSession) }]]);
  const live = [root.id];

  it('allows only a verified ancestry from one workspace, including a hidden live root', () => {
    const current = source(here, [other], other);
    const cached = hidden(there, [root, alpha, one]);
    expect(permissionSessionOwner(current, cached, live, one.id, other.id)).toEqual({
      workspace: there, root: root.id,
    });
    expect(permissionSessionOwner(source(here, [root, alpha, one], root), new Map(), [], one.id, root.id))
      .toEqual({ workspace: here, root: root.id });
    expect(permissionSessionOwner(source(here, [one], one), cached, live, one.id, one.id)).toBeNull();
    expect(permissionSessionOwner(source(here, [one], one), hidden(there, [alpha, root]), live, one.id, one.id))
      .toBeNull();
    expect(permissionSessionOwner(source(here, [one], one), hidden(here, [alpha, root]), live, one.id, one.id))
      .toEqual({ workspace: here, root: root.id });
  });

  it('refuses conflicting workspace claims for intermediate ids and malformed or stale caches', () => {
    const current = source(here, [root, alpha, one], root);
    const conflict = hidden(there, [other, { ...alpha, parent_id: other.id }], other);
    expect(permissionSessionOwner(current, conflict, [root.id, other.id], one.id, root.id)).toBeNull();
    expect(workspaceRequestFallback({ workspace: here, enabled: true }, current, conflict,
      [root.id, other.id], request, root.id, true)).toBe(false);
    const stale = hidden(here, [root, alpha, one]);
    stale.get(root.id)!.workspacePath = there;
    expect(permissionSessionOwner(current, stale, live, one.id, root.id)).toBeNull();
    expect(permissionSessionOwner(current, new Map(), [], one.id, other.id)).toBeNull();
    expect(permissionSessionOwner(source('../relative', sessions, root), new Map(), live, one.id, root.id)).toBeNull();
  });

  it('never infers an unlisted worker belongs to a different concurrent turn', () => {
    expect(resolveInboxWaitingSignals({
      sessions: [other], runningSessionIds: [other.id], sources: [{ sessionId: one.id, kind: 'approval' }],
    })).toEqual([{ sessionId: one.id, kind: 'approval' }]);
  });
});
