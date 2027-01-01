import { describe, expect, it, vi } from 'vitest';
import {
  canSteerQueued, enqueuePrompt, MAX_QUEUE_BUCKETS, queueStorageKey, replaceSavedQueues,
  saveQueueStore, type QueueStore,
} from '../lib/followups';
import { QUEUE_UNDO_MS, removedQueueText, removeForUndo } from '../lib/queueUndo';

const chat = { kind: 'chat', sessionId: 'one', createdAt: 19, workspace: '/project' } as const;
const key = queueStorageKey(chat.sessionId);
const other = queueStorageKey('two');
const owner = { workspace_path: chat.workspace, session_id: chat.sessionId, created_at: chat.createdAt };

function seed() {
  const first = enqueuePrompt({}, chat.sessionId, 'First', { typed: true, target: chat, id: 'a' });
  const second = enqueuePrompt(first.store, chat.sessionId, 'Second', {
    overrides: { agent: 'build', model: null, subtask: false }, target: chat, id: 'b',
  });
  const third = enqueuePrompt(second.store, chat.sessionId, 'Third', {
    target: chat, id: 'c', inPlace: true, quotes: [
      { id: 'q', role: 'file-comment', text: 'Selected\nComment: Review.', detail: 'main.ts:2', turnId: '', messageId: null },
    ],
  });
  return third.store;
}

describe('undo a queue removal', () => {
  it.each(['a', 'b', 'c', undefined])('restores %s once in place without reviving stale bucket callbacks', id => {
    const original = seed();
    const review = removeForUndo(original, chat, id, 100)!;
    expect(review.next[key]?.length ?? 0).toBe(id === undefined ? 0 : 2);
    const elsewhere = [{ id: 'other', text: 'A different conversation', createdAt: 3 }];
    const latest = { ...review.next, [other]: elsewhere };
    const restored = review.restore(latest, chat, 100 + QUEUE_UNDO_MS - 1)!;
    expect(restored[other]).toBe(elsewhere);
    expect(restored[key]).not.toBe(original[key]);
    expect(restored[key]).toHaveLength(3);
    restored[key].forEach((row, i) => expect(row).toBe(original[key][i]));
    expect(canSteerQueued(restored[key][0], owner)).toBe(true);
    expect(restored[key][1].overrides?.agent).toBe('build');
    expect(restored[key][2].quotePreview?.count).toBe(1);
    expect(restored[key][2].inPlace).toBe(true);
    expect(review.restore(latest, chat, 100)).toBeUndefined();
  });

  it.each([undefined, { ...chat, sessionId: 'two' }, { ...chat, workspace: '/new' },
    { ...chat, createdAt: 70 }, { kind: 'draft', workspace: chat.workspace } as const,
  ])('refuses owner changes, including recycled chat identifiers', replacement => {
    const review = removeForUndo(seed(), chat, 'a')!;
    expect(review.restore(review.next, replacement)).toBeUndefined();
    expect(review.restore(review.next, chat)).toBeUndefined();
  });

  it('will not overwrite an edited, reordered, reloaded, appended or expired bucket', () => {
    const store = seed();
    expect(removeForUndo({}, chat)).toBeUndefined();
    expect(removeForUndo(store, chat, 'missing')).toBeUndefined();
    for (const delta of [-1, QUEUE_UNDO_MS, QUEUE_UNDO_MS + 1]) {
      const ticket = removeForUndo(store, chat, 'b', 100)!;
      expect(ticket.restore(ticket.next, chat, 100 + delta)).toBeUndefined();
    }
    for (const replace of ['edit', 'move', 'reload', 'append']) {
      const ticket = removeForUndo(store, chat, 'b')!;
      const rows = ticket.next[key];
      const altered = replace === 'edit' ? [{ ...rows[0], text: 'Edited' }, rows[1]]
        : replace === 'move' ? rows.slice().reverse() : replace === 'reload' ? rows.slice() : [...rows, store[key][1]];
      expect(ticket.restore({ [key]: altered }, chat)).toBeUndefined();
    }
  });

  it('rejects in-place changes to removed metadata and the remaining order', () => {
    const original = seed();
    const review = removeForUndo(original, chat, 'b')!;
    original[key][1].overrides!.agent = 'other';
    expect(review.restore(review.next, chat)).toBeUndefined();
    const moved = removeForUndo(seed(), chat, 'b')!;
    moved.next[key].reverse();
    expect(moved.restore(moved.next, chat)).toBeUndefined();
  });

  it('does not evict a queue added to a full store', () => {
    const review = removeForUndo(seed(), chat)!;
    const latest: QueueStore = {};
    for (let i = 0; i < MAX_QUEUE_BUCKETS; i++) latest[queueStorageKey(String(i))] = seed()[key];
    expect(review.restore(latest, chat)).toBeUndefined();
  });

  it('checks the last saved value before removal or restore and refuses failed writes', () => {
    let wire = '';
    const storage = { getItem: () => wire, setItem: vi.fn((_name: string, value: string) => { wire = value; }) };
    const store = seed();
    const { next } = removeForUndo(store, chat, 'b')!;
    expect(saveQueueStore(store, storage)).toBe(true);
    expect(replaceSavedQueues(store, next, storage)).toBe(true);
    wire = 'changed in a different window';
    expect(replaceSavedQueues(next, store, storage)).toBe(false);
    expect(wire).toBe('changed in a different window');
    expect(storage.setItem).toHaveBeenCalledTimes(2);
    expect(saveQueueStore(next, storage)).toBe(true);
    storage.setItem.mockImplementationOnce(() => { throw new Error('quota'); });
    expect(replaceSavedQueues(next, store, storage)).toBe(false);
    expect(replaceSavedQueues(next, store, null)).toBe(false);
  });
});

describe('recover removed text after failed Undo', () => {
  it('returns each eligible local row in order with its literal completion space', () => {
    const a = enqueuePrompt({}, chat.sessionId, 'Use @main.ts ', { typed: true, target: chat, id: 'a' });
    const b = enqueuePrompt(a.store, chat.sessionId, 'Then verify', { typed: true, target: chat, id: 'b' });
    const removal = removeForUndo(b.store, chat)!;
    const restored = removal.restore(removal.next, chat)!;
    expect(removedQueueText(restored, chat, 1, 1)).toBe('Then verify');
    expect(removedQueueText(restored, chat, 0, 2)).toBe('Use @main.ts \n\nThen verify');
  });

  it('refuses mixed rows, reloaded copies, commands, mismatched or missing ownership and invalid ranges', () => {
    const original = seed();
    expect(removedQueueText(original, chat, 0, 1)).toBe('First');
    expect(removedQueueText(original, chat, 0, 3)).toBeUndefined();
    expect(removedQueueText(original, chat, 1, 1)).toBeUndefined();
    expect(removedQueueText(original, chat, 2, 1)).toBeUndefined();
    expect(removedQueueText(JSON.parse(JSON.stringify(original)), chat, 0, 1)).toBeUndefined();
    expect(removedQueueText(original, { ...chat, workspace: '/elsewhere' }, 0, 1)).toBeUndefined();
    expect(removedQueueText(original, { ...chat, createdAt: 900 }, 0, 1)).toBeUndefined();
    expect(removedQueueText(original, { kind: 'draft', workspace: chat.workspace }, 0, 1)).toBeUndefined();
    for (const [index, count] of [[-1, 1], [0, 0], [0, 4], [0.5, 1], [0, Infinity]]) {
      expect(removedQueueText(original, chat, index, count)).toBeUndefined();
    }
    const command = enqueuePrompt({}, chat.sessionId, '/review', { typed: true, target: chat, id: 'cmd' });
    expect(removedQueueText(command.store, chat, 0, 1)).toBeUndefined();
    original[key][0].text = 'Edited after removal';
    expect(removedQueueText(original, chat, 0, 1)).toBeUndefined();
  });
});
