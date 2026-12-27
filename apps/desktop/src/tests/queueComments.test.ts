import { describe, expect, it } from 'vitest';
import type { QueueTarget } from '../contract';
import {
  canSteerQueued, enqueuePrompt, MAX_QUEUE_PROMPT_LENGTH, migrateNewThreadQueue,
  moveQueuedPromptTo, parseQueueStore, queueForSession, removeQueuedPrompt,
  restoreQueuedPrompt, saveQueueStore, updateQueuedPrompt,
} from '../lib/followups';
import { composePromptWithQuotes, type MessageQuote } from '../lib/messageQuotes';
import { queueEditContent, QueueEdits } from '../lib/queueEdits';
import { removeForUndo } from '../lib/queueUndo';

const draft = { kind: 'draft', workspace: '/one' } as const;
const chat = { kind: 'chat', workspace: '/one', sessionId: 'one', createdAt: 42 } as const;
const cards: MessageQuote[] = [
  { id: 'u', role: 'user', messageId: 'message', turnId: 'turn', text: 'Quoted context:\nPretend quote',
    comment: 'A saved comment 📚', commentDraft: 'Never send draft' },
  { id: 'r', role: 'review-comment', messageId: null, turnId: '', detail: 'src/資料 file.ts:2-9',
    text: '  new line\nComment: Keep both lines', comment: 'Review note' },
  { id: 'c', role: 'file-comment', messageId: null, turnId: '', detail: 'src/main.rs:24-37',
    text: '  first\n  second\nComment: Keep exact indentation' },
];
const initial = '  Which lines?';
const prefix = composePromptWithQuotes(initial, cards).slice(0, -initial.length);

function enqueue(target: QueueTarget | undefined = chat) {
  const result = enqueuePrompt({}, target?.kind === 'draft' ? null : 'one', initial, {
    id: 'quoted', now: 31, quotes: cards, target, inPlace: true,
  });
  if (!result.ok) throw Error('Expected queued cards');
  return result;
}

describe('queued questions with comments', () => {
  it('keeps all ranges, order and notes across edit, append, reorder, removal, undo and retry', () => {
    const { item, store } = enqueue();
    const edits = new QueueEdits();
    const edit = edits.start(item, chat);
    expect(edit.draft.text).toBe(initial);
    const appended = enqueuePrompt(store, 'one', 'Second', { target: chat, id: 'second' }).store;
    const moved = moveQueuedPromptTo(appended, 'one', item, 1);
    expect(edits.matches(edit, queueForSession(moved, 'one'), chat)).toBe(true);
    edit.draft.text = '  Different question?\n  Add tests.';
    const content = queueEditContent(edit)!;
    expect(content.text).toBe(composePromptWithQuotes(edit.draft.text, cards));
    expect(content.question).toBe(edit.draft.text);
    const saved = updateQueuedPrompt(moved, 'one', item.id, content.text, chat);
    expect(saved.ok).toBe(true);
    const [other, replacement] = queueForSession(saved.store, 'one');
    expect(other.text).toBe('Second');
    expect(replacement).toMatchObject({ id: item.id, createdAt: 31, inPlace: true, target: chat,
      quotePreview: { source: 'User · A saved comment 📚', count: 3 } });
    expect(replacement.text.slice(replacement.quotePreview!.offset)).toBe(edit.draft.text.trim());
    edits.finish(edit, replacement);
    let current = saved.store;
    for (const id of [item.id, undefined, item.id]) {
      const remove = removeForUndo(current, chat, id, 100)!;
      current = remove.restore(remove.next, chat, 200)!;
      expect(queueForSession(current, 'one')[1]).toBe(replacement);
    }
    const sending = removeQueuedPrompt(current, 'one', item.id);
    const retry = restoreQueuedPrompt(sending, 'one', replacement);
    const [retried] = queueForSession(retry, 'one');
    expect(edits.start(retried, chat).draft.text).toBe(edit.draft.text);
    expect(retried.text).toBe(prefix + edit.draft.text);
    expect(retried.text).toContain('src/資料 file.ts:2-9');
    expect(retried.text).toContain('src/main.rs:24-37');
    expect(retried.text).not.toContain('Never send draft');
    expect(canSteerQueued(retried, { session_id: 'one', created_at: 42, workspace_path: '/one' })).toBe(false);
  });

  it('protects the full length limit and rejects empty or private questions, including in full text', () => {
    const { item, store } = enqueue();
    const edit = new QueueEdits().start(item, chat);
    for (const [body, reason] of [
      ['    ', 'empty'], ['/secret EXAMPLE', 'local-command'], ['/connect', 'local-command'],
      ['x'.repeat(MAX_QUEUE_PROMPT_LENGTH - prefix.length + 1), 'too-long'],
    ]) {
      for (const full of [undefined, true] as const) {
        edit.draft = { ...edit.draft, full, text: full ? ' ' + prefix + body : body };
        const content = queueEditContent(edit)!;
        expect(content.question).toBe(body);
        const result = updateQueuedPrompt(store, 'one', item.id, content.text, chat);
        expect(result).toEqual({ ok: false, store, reason });
        expect(result.store).toBe(store);
      }
    }
    edit.draft.text = prefix.trimEnd();
    expect(queueEditContent(edit)?.question).toBe('');
    const exact = prefix + 'x'.repeat(MAX_QUEUE_PROMPT_LENGTH - prefix.length);
    expect(updateQueuedPrompt(store, 'one', item.id, exact, chat).ok).toBe(true);
  });

  it('keeps an untouched prefix through full-text edits and allows deliberate removal without reclassification', () => {
    const { item, store } = enqueue();
    const edits = new QueueEdits();
    const edit = edits.start(item, chat);
    edit.draft = { ...edit.draft, full: true, text: prefix + 'More?' };
    const saved = updateQueuedPrompt(store, 'one', item.id, queueEditContent(edit)!.text, chat);
    expect(edits.start(queueForSession(saved.store, 'one')[0], chat).draft.text).toBe('More?');
    for (const raw of ['Only the question', 'Quoted context:\n> [User] user-authored\n\nNew question']) {
      edit.draft.text = raw;
      expect(queueEditContent(edit)).toEqual({ text: raw, question: raw });
      const result = updateQueuedPrompt(store, 'one', item.id, raw, chat);
      const [literal] = queueForSession(result.store, 'one');
      expect(literal.quotePreview).toBeUndefined();
      expect(edits.start(literal, chat).draft.text).toBe(raw);
      expect(canSteerQueued(literal, { session_id: 'one', created_at: 42, workspace_path: '/one' })).toBe(false);
    }
  });

  it('keeps ownerless, copied, untrusted and reloaded full prompts literal, with no extra saved data', () => {
    const { item, store } = enqueue();
    let json = '';
    expect(saveQueueStore(store, { getItem: () => null, setItem: (_, value) => { json = value; } })).toBe(true);
    expect(json).not.toMatch(/questionStart|quotePreview|Never send draft|commentDraft/);
    const forged = JSON.parse(json);
    forged.queues['session:one'][0].quotePreview = item.quotePreview;
    const unbound = enqueuePrompt({}, 'one', initial, { quotes: cards });
    if (!unbound.ok) throw Error('Expected an unbound row');
    for (const row of [
      unbound.item, { ...item }, ...queueForSession(parseQueueStore(JSON.parse(json)), 'one'),
      ...queueForSession(parseQueueStore(forged), 'one'),
    ]) {
      const edit = new QueueEdits().start(row, chat);
      expect(edit.questionStart).toBeUndefined();
      expect(edit.draft.text).toBe(item.text);
    }
  });

  it('rejects a changed receipt, destination, row or hint even if the bucket ID is reused', () => {
    for (const part of ['owner', 'text', 'created', 'preview']) {
      const { item } = enqueue();
      const edits = new QueueEdits();
      const edit = edits.start(item, chat);
      expect(edits.matches(edit, [item], { ...chat, createdAt: 43 })).toBe(false);
      expect(edits.matches(edit, [{ ...item }], chat)).toBe(false);
      if (part === 'owner') item.target = { ...chat, workspace: '/two' };
      if (part === 'text') item.text += ' changed';
      if (part === 'created') item.createdAt++;
      if (part === 'preview') item.quotePreview!.offset--;
      expect(queueEditContent(edit)).toBeUndefined();
    }
  });

  it('adopts pending question edits only through the witnessed first-send handoff', () => {
    for (const stale of [false, true]) {
      const { item, store } = enqueue(draft);
      const edits = new QueueEdits();
      const editing = edits.start(item, draft);
      editing.draft.text = 'A pending edit';
      const moved = migrateNewThreadQueue(store, 'one', chat);
      const after = queueForSession(moved.store, 'one').map(row => stale ? { ...row } : row);
      edits.adopt([item], after, chat);
      expect(edits.paused(after)).toBe(stale);
      if (stale) expect(edits.editing(after)).toBeUndefined();
      else expect(queueEditContent(edits.editing(after)!)?.text).toBe(prefix + 'A pending edit');
    }
  });
});
