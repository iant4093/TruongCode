import { describe, expect, it, vi } from 'vitest';
import type { HomeOverview, HomeSession } from '../contract';
import { projectActivity, projectActivityLabel, verifyHomeRead } from '../lib/homeUnread';
import { emptySessionUiState, saveHomeRead } from '../lib/sessionState';
import { session } from './fixtures';

const active = '/repo/one/app';
const other = '/repo/two/app';
const rows: HomeSession[] = Array.from({ length: 16 }, (_, i) => ({
  ...session({ id: String(10000000 + i) + '-1111-4111-8111-111111111111' }), workspace_path: other,
}));
const first = rows[0]!;
const second = rows[1]!;
const ids = rows.map((row) => row.id);
const project = { path: other, name: 'app', updated_at: 1, session_count: rows.length };
const overview: HomeOverview = { workspace_path: active, projects: [project], sessions: rows };
const state = { ...emptySessionUiState(), unread: ids };

describe('Home project activity', () => {
  const board = { workspacePath: active, sessions: [], activeSession: null };
  const scope = { board, sessionUi: state, overview, pendingDelete: null, tabFailures: [] };
  it('distinguishes attention, failure and unread, protecting hidden, muted, deleted and running chats', () => {
    const shown = rows.slice(0, 8);
    const result = projectActivity({
      ...scope,
      sessionUi: { ...state, muted: [ids[2]!], hidden: [ids[3]!], archived: [ids[4]!] },
      pendingDelete: { hiddenIds: [ids[5]!] },
      tabFailures: [
        { workspace: other, sessionId: first.id, createdAt: first.created_at },
        { workspace: active, sessionId: second.id, createdAt: second.created_at },
      ],
      overview: { ...overview, running_session_ids: [ids[6]!] },
    }, shown, [ids[7]!], [{ sessionId: ids[7]!, kind: 'approval' }]).get(other)!;
    expect(result.readable.map((row) => row.id)).toEqual([first.id, second.id]);
    expect(projectActivityLabel(result)).toBe('4 unread recent chats · 1 waiting for input · 1 failed');
    const waiting = projectActivity({ ...scope, sessionUi: emptySessionUiState() },
      [first], [first.id], [{ sessionId: first.id, kind: 'question' }]).get(other)!;
    expect(projectActivityLabel(waiting)).toBe('1 waiting for input');
    expect(waiting.readable).toEqual([]);
  });

  it('rejects stale, ambiguous, missing and worker owners, including mismatched active lists', () => {
    const worker = { ...first, parent_id: second.id };
    const mixed = { ...first, workspace_path: active };
    const current = { ...overview, projects: [{ ...project, path: active }], sessions: [mixed] };
    for (const source of [
      { ...overview, workspace_path: other },
      { ...overview, projects: [] },
      { ...overview, sessions: [first, first] },
      { ...overview, sessions: [worker] },
      current,
    ]) {
      expect(projectActivity({ ...scope, overview: source }, source.sessions, [], []).size).toBe(0);
    }
    const local = { ...scope, overview: current, board: { ...board, sessions: [mixed] } };
    expect(projectActivity(local, [mixed], [], []).get(active)?.unread).toBe(1);
    expect(projectActivity({ ...local, board: { ...board, sessions: [worker] } }, [mixed], [], []).size).toBe(0);
  });
});

describe('read mark verification', () => {
  const lookup = vi.fn(async (keys: string[]) => rows.filter((row) => keys.includes(row.id)));
  it('bounds owner checks, rejects incomplete replies and stale sessions before writes', async () => {
    expect(await verifyHomeRead(active, other, rows, lookup, async () => overview)).toBe(true);
    expect(lookup.mock.calls.map(([keys]) => keys.length)).toEqual([10, 6]);
    expect(await verifyHomeRead(active, other, rows, async () => [first], async () => overview)).toBe(false);
    for (const source of [
      { ...overview, workspace_path: other },
      { ...overview, projects: [] },
      { ...overview, sessions: [{ ...first, updated_at: first.updated_at + 1 }] },
      { ...overview, sessions: [{ ...first, created_at: first.created_at - 1 }] },
      { ...overview, sessions: [{ ...first, workspace_path: active }] },
      { ...overview, sessions: [{ ...first, parent_id: second.id }] },
      { ...overview, running_session_ids: [first.id] },
    ]) expect(await verifyHomeRead(active, other, [first], lookup, async () => source)).toBe(false);
    expect(lookup).toHaveBeenCalledTimes(2);
  });

  it('preserves unrelated preferences and refuses conflicting, failed or intercepted writes', () => {
    const current = { ...state, pinned: [second.id], future: 'kept' };
    const getItem = vi.fn(() => JSON.stringify(current));
    const setItem = vi.fn();
    const storage = { getItem, setItem };
    expect(saveHomeRead(state, [first.id], storage)).toEqual({ ...state, unread: ids.slice(1) });
    expect(JSON.parse(setItem.mock.calls[0]![1])).toEqual({ ...current, unread: ids.slice(1) });
    for (const change of [
      { unread: [first.id, 'new'] }, { muted: [first.id] }, { hidden: [first.id] }, { archived: [first.id] },
    ]) {
      getItem.mockReturnValueOnce(JSON.stringify({ ...current, ...change }));
      expect(saveHomeRead(state, [first.id], storage)).toBe('stale');
    }
    getItem.mockReturnValueOnce(JSON.stringify(current)).mockReturnValueOnce('{}');
    expect(saveHomeRead(state, [first.id], storage)).toBe('stale');
    expect(setItem).toHaveBeenCalledTimes(1);
    setItem.mockImplementationOnce(() => { throw new Error('Quota exceeded'); });
    expect(saveHomeRead(state, [first.id], storage)).toBe('failed');
    expect(state.unread).toContain(first.id);
  });
});
