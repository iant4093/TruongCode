import { describe, expect, it } from 'vitest';
import type { QueueTarget } from '../contract';
import {
  enqueuePrompt, migrateNewThreadQueue, moveQueuedPrompt, queueForSession,
  updateQueuedPrompt, type QueuedPrompt,
} from '../lib/followups';
import { QueueEdits, reviewableEdit } from '../lib/queueEdits';

const draft = { kind: 'draft', workspace: '/one' } as const;
const chat = { kind: 'chat', workspace: '/one', sessionId: 'one', createdAt: 42 } as const;
const row = (target: QueueTarget = chat): QueuedPrompt => ({ id: 'first', text: 'Original', createdAt: 1, target });

describe('unfinished queue edits', () => {
  it('offers steering review only for ordinary literal text on both sides of the edit', () => {
    const edits = new QueueEdits();
    const item = row();
    const edit = edits.start(item, chat);
    expect(reviewableEdit(edit, ' More details 🦜\n  here ')).toBe(true);
    for (const text of ['', ' ', '!shell', ' /custom', '\u200d/run', 'token=sample', 'x'.repeat(50_001),
      '[image 2]', 'Question\nLocal file "path"', 'Before @pasted-text-1.txt', '\u202eunknown']) {
      expect(reviewableEdit(edit, text)).toBe(false);
      expect(reviewableEdit(edits.start({ ...item, text }, chat), 'New')).toBe(false);
    }
    expect(reviewableEdit({ ...edit, questionStart: 2 }, 'New')).toBe(false);
    expect(reviewableEdit({ ...edit, draft: { ...edit.draft, full: true } }, 'New')).toBe(false);
  });

  it('verifies the exact item, lease and owner, including reused IDs, without changing persisted prompts', () => {
    const edits = new QueueEdits();
    const item = row();
    const edit = edits.start(item, chat);
    edit.draft = { text: 'Unsaved replacement', start: 3, end: 12, top: 11, direction: 'backward' };
    expect(edits.matches(edit, [item], chat)).toBe(true);
    expect(edits.matches(edit, [row()], chat)).toBe(false);
    for (const owner of [undefined, draft, { ...chat, createdAt: 43 }, { ...chat, workspace: '/two' }]) {
      expect(edits.matches(edit, [item], owner)).toBe(false);
    }
    expect(JSON.stringify(item)).toEqual(JSON.stringify(row()));
    expect(new QueueEdits().editing([item])).toBeUndefined();
    const current = edits.start(item, chat);
    edits.finish(edit);
    expect(edits.matches(edit, [item], chat)).toBe(false);
    expect(edits.editing([item])).toBe(current);
  });

  it('isolates two chats and carries a missed completion through Save, reordering and removal', () => {
    const edits = new QueueEdits();
    const initial = enqueuePrompt({}, chat.sessionId, 'First', { target: chat }).store;
    const store = enqueuePrompt(initial, chat.sessionId, 'Second', { target: chat }).store;
    const rows = queueForSession(store, chat.sessionId);
    const edit = edits.start(rows[1], chat);
    const other = row({ ...chat, sessionId: 'two' });
    const second = edits.start(other, other.target!);
    expect(edits.defer(rows)).toBe(true);
    expect(edits.paused([other])).toBe(false);
    edits.finish(second);
    expect(edits.defer([other])).toBe(false);
    const moved = moveQueuedPrompt(store, chat.sessionId, edit.item.id, 'up');
    expect(edits.matches(edit, queueForSession(moved, chat.sessionId), chat)).toBe(true);
    const saved = updateQueuedPrompt(moved, chat.sessionId, edit.item.id, 'After').store;
    const [replacement, first] = queueForSession(saved, chat.sessionId);
    expect(replacement).not.toBe(edit.item);
    edits.finish(edit, replacement);
    expect(edits.editing([replacement, first])).toBeUndefined();
    expect(edits.defer([replacement])).toBe(true);
    expect(edits.defer([first])).toBe(true);
    edits.resume([replacement, first]);
    expect(edits.defer([replacement, first])).toBe(false);
  });

  it.each([false, true])('adopts an unchanged draft only with an exact receipt (missed completion %s)', missed => {
    const edits = new QueueEdits();
    const initial = enqueuePrompt({}, null, 'Original', { target: draft }).store;
    const before = queueForSession(initial, null);
    const edit = edits.start(before[0], draft);
    edit.draft.text = 'In memory only';
    if (missed) edits.defer(before);
    const moved = migrateNewThreadQueue(initial, chat.sessionId, chat);
    const after = queueForSession(moved.store, chat.sessionId);
    edits.adopt(before, after, chat);
    expect(edits.editing(before)).toBeUndefined();
    const resumed = edits.editing(after)!;
    expect(resumed.draft.text).toBe('In memory only');
    expect(edits.matches(resumed, after, chat)).toBe(true);
    expect(edits.matches(edit, after, chat)).toBe(false);
    expect(edits.paused(after)).toBe(missed);
    edits.finish(resumed);
    expect(edits.defer(after)).toBe(missed);
  });

  it.each([undefined, { ...chat, workspace: '/two' }])('keeps ambiguous first-send migrations paused without exposing a draft', owner => {
    const edits = new QueueEdits();
    const before = [row(draft)];
    edits.start(before[0], draft).draft.text = 'Private version';
    const after = [{ ...row(), target: undefined }];
    edits.adopt(before, after, owner);
    expect(edits.defer(after)).toBe(true);
    expect(edits.editing(after)).toBeUndefined();
    expect(JSON.stringify(after)).not.toContain('Private version');
  });
});
