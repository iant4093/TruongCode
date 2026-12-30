import { expect, it } from 'vitest';
import type { SessionDto } from '../contract';
import { buildInboxModel, inboxIsCaughtUp, type InboxInput } from '../lib/inbox';

function chat(id: string, updated_at: number, parent_id: string | null = null): SessionDto {
  return { id, title: id, mode: 'build', model_id: 'm', parent_id, created_at: 1, updated_at };
}
const sessions = [
  chat('A', 2), chat('B', 500), chat('C', 4), chat('D', 9), chat('E', 5),
  chat('subA', 10, 'A'), chat('leafA', 88, 'subA'), chat('anotherA', 900, 'A'),
];
const model = (runningSessionIds: readonly string[], patch: Partial<InboxInput> = {}) =>
  buildInboxModel({ runningSessionIds, sessions, workspacePath: 'C:/CODE', overview: null, ...patch });
const ids = (rows: ReturnType<typeof model>['working']) => rows.map(r => r.session.id);

it('uses native start order across projects, including optimistic pending starts, regardless of activity', () => {
  const overview = { projects: [], sessions: [{ ...chat('foreign', 200), workspace_path: 'C:/OTHER' }] };
  const running = Object.freeze(['A', 'foreign', 'B']);
  expect(ids(model(running, { overview }).working)).toEqual(running);
  const changed = sessions.map(row => row.id === 'B' ? { ...row, updated_at: 1000, title: 'New title' } : row);
  const next = [...running, 'C'];
  expect(ids(model(next, { overview, sessions: changed.reverse() }).working)).toEqual(next);
  expect(ids(model(['B', 'C', 'A', 'A'], { runningSessionId: 'C' }).working)).toEqual(['B', 'C', 'A']);
  expect(ids(model([], { runningSessionId: 'C' }).working)).toEqual([]);
  expect(ids(model([], { runningSessionIds: undefined, runningSessionId: 'C' }).working)).toEqual(['C']);
});

it('shows a worker family once at its earliest still active run, keeping the primary busy state separate', () => {
  const before = model(['leafA', 'C', 'anotherA', 'A', 'subA']);
  expect(ids(before.working)).toEqual(['A', 'C']);
  expect(before.working[0]).toMatchObject({ running: true, workerRunning: false });
  const shifted = model(['C', 'anotherA', 'subA']);
  expect(ids(shifted.working)).toEqual(['C', 'A']);
  expect(shifted.working[1]).toMatchObject({ running: false, workerRunning: true });
  expect(inboxIsCaughtUp(model(['leafA']))).toBe(false);
  expect(inboxIsCaughtUp(model([]))).toBe(true);
  expect(ids(model([]).recent)).toEqual(['B', 'D', 'E', 'C', 'A']);
});

it('keeps drafts, waiting and unread ahead of worker families and restores pins after completion', () => {
  const patch = { pinnedIds: ['A', 'D', 'E'], unreadIds: ['C'] };
  const runs = ['leafA', 'B', 'C'];
  const mixed = model(runs, patch);
  expect(ids(mixed.pinned)).toEqual(['D', 'E']);
  expect(ids(mixed.needs)).toEqual(['C']);
  expect(ids(mixed.working)).toEqual(['A', 'B']);
  expect(ids(model([], patch).pinned)).toEqual(['A', 'D', 'E']);
  const waiting = model(runs, { ...patch, waiting: [{ sessionId: 'A', kind: 'approval' }] });
  expect(ids(waiting.needs)).toEqual(['A', 'C']);
  expect(waiting.needs[0].workerRunning).toBe(true);
  expect(ids(waiting.working)).toEqual(['B']);
  const draft = model(runs, { ...patch, drafts: { 'session:A': 'Unsent' } });
  expect(draft.drafts).toMatchObject([{ sessionId: 'A', workerRunning: true, running: false }]);
  expect(ids(draft.working)).toEqual(['B']);
});

it('retains unread marks and worker-family order until an approval or question arrives', () => {
  const data = { unreadIds: ['B', 'A', 'D'], pinnedIds: ['D', 'A'], needsAttentionOnly: true };
  const runs = ['leafA', 'B'];
  const before = model(runs, data);
  expect(ids(before.working)).toEqual(['A', 'B']);
  expect(before.working[0]).toMatchObject({ workerRunning: true, running: false, unread: true });
  expect(ids(before.pinned)).toEqual(['D']);
  expect(ids(before.unseen)).toEqual(['A', 'B', 'D']);
  const waiting = model(runs, { ...data, waiting: [{ sessionId: 'B', kind: 'approval' }] });
  expect(ids(waiting.needs)).toEqual(['B']);
  expect(ids(waiting.working)).toEqual(['A']);
  expect(ids(waiting.unseen)).toEqual(['B', 'A', 'D']);
  expect(ids(model([], data).unseen)).toEqual(['D', 'A', 'B']);
});

it.each(['hiddenIds', 'archivedIds', 'pendingDeletedIds'] as const)(
  'does not infer activity through %s on a child, intermediate or root', key => {
    for (const id of ['leafA', 'subA', 'A']) {
      const result = model(['leafA'], { [key]: [id], activeSessionId: 'A' });
      expect(result.working).toEqual([]);
      expect(result.recent.every(row => !row.running && !row.workerRunning)).toBe(true);
    }
  },
);

it('rejects missing, cyclic, contradictory, malformed and cross-project worker chains', () => {
  const noMid = sessions.filter(row => row.id !== 'subA');
  for (const broken of [
    [...sessions, chat('A', 2)],
    [...sessions, chat('subA', 2, 'B')],
    [...sessions, chat('leafA', 2)],
    noMid,
    [...noMid, chat('subA', 2, 'leafA')],
    [...noMid, chat('subA', 2, '')],
    [...noMid, chat('subA', 2, 'subA')],
    [...noMid, { ...chat('subA', 2, 'A'), created_at: NaN }],
    [...noMid, { ...chat('subA', 2, 'A'), workspace_path: 'C:/OTHER' }],
  ]) expect(model(['leafA'], { sessions: broken }).working).toEqual([]);
  expect(model(['leafA'], { workspacePath: '' }).working).toEqual([]);
  const foreign = { ...chat('A', 21), workspace_path: 'C:/OTHER' };
  for (const row of [
    foreign,
    { ...foreign, workspace_path: 'C:/CODE', created_at: 80 },
    { ...foreign, id: 'leafA' },
    { ...foreign, id: 'subA' },
  ]) expect(model(['leafA'], { overview: { projects: [], sessions: [row] } }).working).toEqual([]);
  expect(model(['leafA'], {
    sessions: sessions.filter(row => row.id !== 'A'), overview: { projects: [], sessions: [foreign] },
  }).working).toEqual([]);
  expect(ids(model(['leafA'], {
    overview: { projects: [], sessions: [{ ...foreign, workspace_path: 'C:\\CODE\\' }] },
  }).working)).toEqual(['A']);
});

it('resolves shared deep ancestry without recursion or duplicating primary rows', () => {
  const family = Array.from({ length: 10_000 }, (_, i) =>
    chat(String(i), 1 + i, i === 0 ? null : String(i - 1)));
  expect(ids(model(['9999', '8999', '7999'], { sessions: family.reverse() }).working)).toEqual(['0']);
});
