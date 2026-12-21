import { describe, expect, it } from 'vitest';
import { retainTabFailures, tabFailure, waitingTabs } from '../lib/tabActivity';
import { tabTitleAttribute } from '../lib/tabs';
import { session } from './fixtures';

const chat = session();
const root = { workspace: '/work/demo', root: chat.id };
const current = {
  board: { workspacePath: root.workspace, sessions: [chat], activeSession: null },
  sessionUi: { hidden: [], archived: [], unread: [chat.id] },
  pendingDelete: null,
  preferences: { openTabs: [{ id: 'v', sessionId: chat.id }, { id: 'v2', sessionId: chat.id }] },
  overview: null,
};
const failure = { sessionId: chat.id, workspace: root.workspace, createdAt: chat.created_at };

describe('session tab activity ownership', () => {
  it('retains just an owner stamp for a verified failed root', () => {
    expect(tabFailure(current, chat.id, root)).toEqual(failure);
    expect(tabFailure(current, chat.id, null)).toBeUndefined();
    expect(tabFailure(current, chat.id, { ...root, workspace: '/other/demo' })).toBeUndefined();
    expect(tabFailure(current, chat.id, { ...root, root: 'another' })).toBeUndefined();
  });

  it('drops a failure when read, running again, closed, hidden, archived, moved, reparented or replaced', () => {
    const errors = [failure];
    expect(retainTabFailures(current, errors, new Set())).toBe(errors);
    expect(retainTabFailures(current, errors, new Set([chat.id]))).toEqual([]);
    for (const change of [
      { sessionUi: { ...current.sessionUi, unread: [] } },
      { sessionUi: { ...current.sessionUi, hidden: [chat.id] } },
      { sessionUi: { ...current.sessionUi, archived: [chat.id] } },
      { pendingDelete: { hiddenIds: [chat.id] } },
      { preferences: { openTabs: [] } },
      { board: { ...current.board, workspacePath: '/other/demo' } },
      { board: { ...current.board, sessions: [] } },
      { board: { ...current.board, sessions: [{ ...chat, parent_id: 'worker' }] } },
      { board: { ...current.board, sessions: [{ ...chat, created_at: chat.created_at + 1 }] } },
      { board: { ...current.board, sessions: [chat, { ...chat, created_at: chat.created_at + 1 }] } },
    ]) expect(retainTabFailures({ ...current, ...change }, errors, new Set())).toEqual([]);
  });

  it('only shows live, verified waiting roots and gives approval priority', () => {
    const sources = [
      { key: 'q', sessionId: 'child', kind: 'question' }, { key: 'p', sessionId: 'worker', kind: 'approval' },
      { key: 's', sessionId: chat.id, kind: 'question' },
    ] as const;
    const running = new Set([chat.id]);
    const initial = waitingTabs(current, sources, running, () => root);
    expect([...initial.waiting]).toEqual([[chat.id, 'approval']]);
    expect(waitingTabs(current, sources, new Set(), () => root).waiting.size).toBe(0);
    expect(waitingTabs(current, sources, running, () => null).waiting.size).toBe(0);
    expect(waitingTabs(current, sources, running, () => ({ ...root, workspace: '/other/demo' })).waiting.size).toBe(0);
    const moved = { ...current, board: { ...current.board, workspacePath: '/other/demo' } };
    const elsewhere = () => ({ ...root, workspace: '/other/demo' });
    expect(waitingTabs(moved, sources, running, elsewhere, initial.owners).waiting.size).toBe(0);
    const replaced = { ...current, board: { ...current.board, sessions: [{ ...chat, created_at: 7 }] } };
    const invalidated = waitingTabs(replaced, sources, running, () => root, initial.owners);
    expect(invalidated.waiting.size).toBe(0);
    expect(waitingTabs(current, sources, running, () => root, invalidated.owners).waiting.size).toBe(0);
    expect(waitingTabs(current, [], running, () => root, initial.owners).owners.size).toBe(0);
  });

  it('keeps stop, input, failure, unread and pin announcements unambiguous', () => {
    const waiting = { title: 'Chat', waiting: 'question', busy: true, pinned: true } as const;
    expect(tabTitleAttribute(waiting)).toBe('Chat · Needs input · Pinned');
    expect(tabTitleAttribute({ ...waiting, stopping: true })).toBe('Chat · Stopping… · Pinned');
    expect(tabTitleAttribute({ ...waiting, busy: false })).toBe('Chat · Pinned');
    expect(tabTitleAttribute({ title: 'Chat', busy: false, unread: true, failed: true }))
      .toBe('Chat · Turn failed · Unread');
    expect(tabTitleAttribute({ title: 'Chat', busy: true, failed: true })).toBe('Chat · Turn running');
    expect(tabTitleAttribute({ title: 'Chat', busy: false, failed: true })).toBe('Chat');
  });
});
