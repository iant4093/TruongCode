import { describe, expect, it } from 'vitest';
import { sessionMenuRow, type SessionMenuTarget } from '../lib/sessionMenu';
import { SESSION_ID, session } from './fixtures';

const initial = session();
const current = { ...initial, title: 'Renamed', updated_at: initial.updated_at + 42 };
const reused = { ...current, created_at: initial.created_at + 1 };
const workspacePath = 'C:/Work/demo';
const target: SessionMenuTarget = { workspacePath, sessionId: SESSION_ID, session: initial, source: 'board' };
const empty = { activeSessionId: null, activeSession: null, sessions: [], workspacePath };
const local = { ...empty, sessions: [current], activeSessionId: SESSION_ID, activeSession: current };
const recent = { ...current, workspace_path: 'C:\\Work\\demo\\' };

describe('session menu ownership', () => {
  it('uses fresh titles for matching board, tab, header and overview identities', () => {
    expect(sessionMenuRow(target, local, [recent], [])).toEqual(current);
    expect(sessionMenuRow(target, { ...local, sessions: [] }, [], [])).toEqual(current);
    expect(sessionMenuRow({ ...target, source: 'overview' }, empty, [recent], [])).toEqual(current);
  });

  it('rejects missing, replaced, moved, pending-deleted or ambiguous rows across every surface', () => {
    const overview = { ...target, source: 'overview' as const };
    expect(sessionMenuRow(target, empty, [recent], [])).toBeNull();
    expect(sessionMenuRow(overview, local, [], [])).toBeNull();
    expect(sessionMenuRow(target, local, [recent], [SESSION_ID])).toBeNull();
    expect(sessionMenuRow(target, { ...local, activeSession: reused }, [], [])).toBeNull();
    expect(sessionMenuRow(target, { ...local, activeSessionId: null }, [], [])).toBeNull();
    expect(sessionMenuRow(target, { ...local, sessions: [reused] }, [recent], [])).toBeNull();
    expect(sessionMenuRow(target, { ...local, sessions: [current, current] }, [], [])).toBeNull();
    expect(sessionMenuRow(target, { ...local, workspacePath: '/moved' }, [], [])).toBeNull();
    expect(sessionMenuRow(overview, empty, [recent, recent], [])).toBeNull();
    expect(sessionMenuRow(target, local, [{ ...recent, workspace_path: '/other' }], [])).toBeNull();
    expect(sessionMenuRow(target, local, [{ ...recent, parent_id: 'new parent' }], [])).toBeNull();
    expect(sessionMenuRow({ ...target, session: { ...initial, created_at: NaN } }, local, [], [])).toBeNull();
  });

  it('preserves a keyed Search result beyond the recent list, unless current rows conflict', () => {
    const search = { ...target, source: 'search' as const };
    expect(sessionMenuRow(search, empty, [], [])).toEqual(initial);
    expect(sessionMenuRow(search, empty, [recent], [])).toEqual(current);
    expect(sessionMenuRow(search, { ...empty, sessions: [reused] }, [], [])).toBeNull();
    expect(sessionMenuRow(search, empty, [{ ...recent, created_at: reused.created_at }], [])).toBeNull();
    expect(sessionMenuRow(search, empty, [], [initial.id])).toBeNull();
  });
});
