import { describe, expect, it } from 'vitest';
import { pinActivity } from '../lib/pinActivity';
import { editPinFolders, PIN_COLORS, type PinFolder } from '../lib/pinFolders';
import { parseSessionState, samePinLayout, saveSessionUpdate, withPinFolders } from '../lib/sessionState';
import { layoutSessions } from '../lib/sessions';
import { retainTabFailures, tabFailure, waitingTabs } from '../lib/tabActivity';
import { session } from './fixtures';

const workspace = '/work/demo';
const chats = ['a', 'b', 'c', 'd'].map((id, i) => session({ id, created_at: 100 + i }));
const worker = session({ id: 'worker', parent_id: 'a' });
const rows = layoutSessions([...chats, worker]).map((row) => ({ ...row, projectName: 'Demo', workspacePath: workspace }));
const pinned = chats.map((row) => row.id);
const members = chats.map((row) => ({ id: row.id, createdAt: row.created_at }));
const folder: PinFolder = { id: 'one', name: 'Release', workspace, collapsed: true, members };
const owners = new Map(members.map((m) => [m.id, m.createdAt]));
const failure = { workspace, sessionId: 'c', createdAt: 102 };
const live: Parameters<typeof pinActivity>[2] = {
  owners, active: null, muted: new Set(), unread: new Set(['c', 'd']), failures: [failure],
  running: new Set(['a', 'b']), stopping: new Set(), waiting: new Map([['a', 'approval'], ['b', 'question']]),
};
const scope = {
  board: { workspacePath: workspace, sessions: [...chats, worker], activeSession: null },
  preferences: { openTabs: [] }, pendingDelete: null, overview: null,
  sessionUi: parseSessionState({ pinned, unread: [...live.unread], pinFolders: [folder] }),
};

describe('collapsed pin activity', () => {
  it('prioritizes approval over input, failure and unread independently of row order or duplicate views', () => {
    expect(pinActivity(folder, [...rows, ...rows].reverse(), live)).toEqual({ mark: 'approval', unread: 2 });
    expect(pinActivity(folder, rows, { ...live, active: 'worker' })).toEqual({ mark: 'question', unread: 2 });
    expect(pinActivity(folder, rows, { ...live, active: 'b', stopping: new Set(['a']) }))
      .toEqual({ mark: 'failed', unread: 2 });
    expect(pinActivity(folder, rows, { ...live, waiting: undefined, active: 'c' })).toEqual({ mark: 'unread', unread: 1 });
    expect(pinActivity({ ...folder, collapsed: false }, rows, live)).toEqual({ mark: undefined, unread: 2 });
  });

  it('suppresses muted passive results but still signals a live decision, with busy and stopping precedence', () => {
    const muted = { ...live, muted: new Set(pinned) };
    expect(pinActivity(folder, rows, muted)).toEqual({ mark: 'approval', unread: 0 });
    expect(pinActivity(folder, rows, { ...muted, active: 'a' }).mark).toBe('question');
    expect(pinActivity(folder, rows, { ...muted, waiting: undefined }).mark).toBeUndefined();
    const idle = { ...live, running: new Set<string>(), muted: new Set(['c']) };
    expect(pinActivity(folder, rows, idle)).toEqual({ mark: 'unread', unread: 1 });
    expect(pinActivity(folder, rows, { ...idle, running: new Set(['d']) }).mark).toBeUndefined();
    expect(pinActivity(folder, rows, { ...idle, stopping: new Set(['d']) }).mark).toBeUndefined();
  });

  it('rejects stale owner, project, failure and membership records without substituting another chat', () => {
    expect(pinActivity(folder, rows, { ...live, owners: new Map() })).toEqual({ mark: undefined, unread: 0 });
    expect(pinActivity({ ...folder, workspace: '/other' }, rows, live).mark).toBeUndefined();
    const onlyC = { ...folder, members: [members[2]!] };
    expect(pinActivity(onlyC, rows, { ...live, owners: new Map([['c', 555]]) }).mark).toBeUndefined();
    expect(pinActivity(onlyC, rows.filter((row) => row.session.id !== 'c'), live).mark).toBeUndefined();
    for (const mismatch of [{ workspace: '/other' }, { createdAt: 999 }, { sessionId: 'worker' }]) {
      expect(pinActivity(onlyC, rows, { ...live, failures: [{ ...failure, ...mismatch }] }).mark).toBe('unread');
    }
    expect(pinActivity(onlyC, rows, { ...live, unread: new Set() }).mark).toBeUndefined();
  });

  it('tracks a closed pin by exact live primary and expires it on unpin, hiding, deletion or owner change', () => {
    const origin = { root: 'c', workspace };
    expect(tabFailure(scope, 'c', origin)).toEqual(failure);
    expect(retainTabFailures(scope, [failure], new Set())).toEqual([failure]);
    const pending = [{ key: 'q', kind: 'question' as const, sessionId: 'worker' }];
    const root = () => ({ root: 'a', workspace });
    const waiting = waitingTabs(scope, pending, live.running, root);
    expect([...waiting.waiting]).toEqual([['a', 'question']]);
    const removed = { ...scope, sessionUi: { ...scope.sessionUi, pinFolders: [] } };
    const vanished = waitingTabs(removed, pending, live.running, root, waiting.owners);
    expect(vanished.waiting.size).toBe(0);
    expect(waitingTabs(scope, pending, live.running, root, vanished.owners).waiting.size).toBe(0);
    for (const patch of [
      { pendingDelete: { hiddenIds: ['c'] } },
      { sessionUi: { ...scope.sessionUi, hidden: ['c'] } },
      { sessionUi: { ...scope.sessionUi, archived: ['c'] } },
      { sessionUi: { ...scope.sessionUi, pinned: [] } },
      { sessionUi: { ...scope.sessionUi, pinFolders: [{ ...folder, workspace: '/other' }] } },
      { sessionUi: { ...scope.sessionUi, pinFolders: [{ ...folder, members: [{ id: 'c', createdAt: 999 }] }] } },
      { board: { ...scope.board, sessions: [session({ id: 'c', created_at: 999 })] } },
      { board: { ...scope.board, sessions: [] } },
      { board: { ...scope.board, sessions: [session({ id: 'c', parent_id: 'worker', created_at: 102 })] } },
    ]) expect(retainTabFailures({ ...scope, ...patch }, [failure], new Set())).toEqual([]);
  });
});

describe('pin folder colors', () => {
  it('keeps the old neutral shape and validates only built-in color names', () => {
    const read = (color: unknown) => parseSessionState({ pinned, pinFolders: [{ ...folder, color }] }).pinFolders;
    for (const color of PIN_COLORS) expect(read(color)).toEqual([{ ...folder, color }]);
    for (const unknown of [undefined, null, true, { blue: true }, 'Blue', '#ff8800', 'url(https://invalid.local)']) {
      expect(read(unknown)).toEqual([folder]);
    }
  });

  it('retains the choice during a move or rename and resets it explicitly without changing the pin order', () => {
    const owner = { ...members[0]!, workspace };
    const created = editPinFolders([], { kind: 'create', name: 'A', owner, color: 'blue' });
    const placed = editPinFolders(created, { kind: 'assign', folder: created[0]!, owner: { ...members[1]!, workspace } });
    const named = editPinFolders(placed, { kind: 'rename', folder: placed[0]!, name: 'B' });
    expect(named[0]).toMatchObject({ color: 'blue', name: 'B', members: members.slice(0, 2) });
    const neutral = editPinFolders(named, { kind: 'rename', folder: named[0]!, name: 'B', color: null });
    expect(neutral[0]).not.toHaveProperty('color');
    expect(named[0]?.color).toBe('blue');
    expect(editPinFolders(neutral, { kind: 'rename', folder: neutral[0]!, name: 'B', color: null })).toBe(neutral);
  });

  it('compares concurrent color-only edits, preserving the newer local choice', () => {
    const before = scope.sessionUi;
    const current = withPinFolders(before, [{ ...folder, color: 'green' }]);
    const proposed = withPinFolders(before, [{ ...folder, color: 'amber' }]);
    let raw = JSON.stringify(current);
    const storage = { getItem: () => raw, setItem: (_key: string, value: string) => { raw = value; } };
    expect(samePinLayout(before, current)).toBe(false);
    expect(samePinLayout(current, proposed)).toBe(false);
    expect(saveSessionUpdate(before, proposed, storage)).toBe('stale');
    expect(JSON.parse(raw)).toEqual(current);
    expect(saveSessionUpdate(current, proposed, storage)).toBe('ok');
    expect(JSON.parse(raw)).toEqual(proposed);
  });
});
