import { describe, expect, it } from 'vitest';
import {
  allSessionPrompts, canSteerQueued, enqueuePrompt, loadQueueStore, migrateNewThreadQueue, parseQueueStore,
  queuedRecall, queueStorageKey, replaceSavedQueues, resumeWithdrawn, saveQueueStore, updateQueuedPrompt, type EnqueueOptions,
  type QueueStore, type QueuedPrompt,
} from '../lib/followups';
import { queueDelivery } from '../lib/queueDelivery';
import { removeForUndo } from '../lib/queueUndo';
import {
  draftDelivery, loadWorkspaceDrafts, replaceSavedDraftQueue, replaceWorkspaceDrafts, saveWorkspaceDrafts,
} from '../lib/workspaceDrafts';

const target = { kind: 'chat', workspace: '/sample', sessionId: 'one', createdAt: 10 } as const;
const draft = { kind: 'draft', workspace: target.workspace } as const;
const key = queueStorageKey(target.sessionId);
const question = 'Review this change 🔍';
function create(options: EnqueueOptions = {}, text = question) {
  const result = enqueuePrompt({}, options.target?.kind === 'draft' ? null : 'one', text, {
    target, now: 42, id: 'test', ...options,
  });
  if (!result.ok) throw Error('Queue fixture rejected');
  return result;
}

function restored(store: QueueStore, chat: string | null = 'one') {
  const copy = JSON.parse(JSON.stringify(store));
  const loaded = parseQueueStore({ version: 1, queues: copy });
  const row = allSessionPrompts(loaded, chat)[0];
  if (!row) throw Error('Lost a valid saved prompt');
  return row;
}

describe('global history of queued messages', () => {
  it.each(['session', 'project'])('checks exact %s storage even when an obsolete marker is ignored', kind => {
    let value = '';
    const storage = {
      getItem() { return value; },
      setItem(_key: string, next: string) { value = next; },
      removeItem() { value = ''; },
    };
    const { store, item } = create({ target: kind === 'session' ? target : draft });
    const workspace = draft.workspace;
    if (kind === 'session') expect(saveQueueStore(store, storage)).toBe(true);
    else expect(saveWorkspaceDrafts({ entries: [{ workspace, queue: [item] }] }, storage)).toBe(true);
    const previous = value.replace(question, 'Different draft');
    value = previous;
    const sessions = kind === 'session' ? loadQueueStore(storage) : undefined;
    const book = loadWorkspaceDrafts(storage);
    const row = sessions ? sessions[key]![0] : book.entries[0]?.queue?.[0];
    expect(row?.text).toBe('Different draft');
    expect(row?.recall).toBeUndefined();
    const commit = () => sessions ? replaceSavedQueues(sessions, sessions, storage) :
      replaceSavedDraftQueue(book, book, workspace, storage);
    const competing = previous.replace(String(item.recall), '0');
    expect(competing).not.toBe(previous);
    value = competing;
    expect(commit()).toBe(false);
    expect(value).toBe(competing);
    value = previous;
    if (!sessions) {
      const held = draftDelivery(book, workspace, row!)!;
      expect(held.pending.recall).toBeUndefined();
      expect(replaceWorkspaceDrafts(book, { entries: [] }, workspace, undefined, held, storage)).toBe(true);
      expect(replaceWorkspaceDrafts({ entries: [] }, book, workspace, held, undefined, storage)).toBe(true);
    } else expect(commit()).toBe(true);
    expect(value).not.toContain('"recall"');
    expect(value).toContain('Different draft');
    expect(commit()).toBe(true);
    value = previous;
    expect(commit()).toBe(false);
  });

  it('remembers an unchanged original through restart without new steering authority or a second stored copy', () => {
    const { item, store } = create({ typed: true });
    const row = restored(store);
    expect(row.recall).toBeTypeOf('number');
    expect(JSON.stringify(row).split(question)).toHaveLength(2);
    expect(queuedRecall(row, target)).toBe(question);
    expect(queuedRecall(row, { ...target, createdAt: 0 })).toBeUndefined();
    expect(canSteerQueued(row, {
      session_id: 'one', workspace_path: target.workspace, created_at: 10,
    })).toBe(false);
    expect(queuedRecall({ ...row, text: 'Changed after load' }, target)).toBeUndefined();
    expect(queuedRecall({ ...row, overrides: { subtask: true, agent: null, model: null } }, target)).toBeUndefined();
    const pending = queueDelivery(store, item, target)!;
    expect(queuedRecall(pending.pending, target)).toBeUndefined();
    expect(queuedRecall(restored(pending.next), target)).toBe(question);
    expect(queuedRecall(restored(pending.settle(pending.next, 'rejected')!), target)).toBe(question);
    expect(queuedRecall(restored(pending.settle(pending.next, 'unconfirmed')!), target)).toBe(question);
    const late = { ...pending.pending, delivery: { destination: target, attempt: 'a'.repeat(32) } };
    expect(restored({ [key]: [late] }).recall).toBeUndefined();
  });

  it('strips malformed, stale or absent markers on load without dropping or rewriting the prompt', () => {
    const { item } = create();
    for (const changes of [
      { id: 'different' }, { text: 'Different text' }, { text: 'x'.repeat(20) }, { createdAt: 41 },
      { target: { ...target, createdAt: 11 } }, { target: { ...target, workspace: '/other' } },
      { target: undefined }, { recall: false }, { recall: null }, { recall: 'plain' }, { recall: -1 },
      { recall: 7.5 }, { recall: undefined }, { quotePreview: {} }, { overrides: { subtask: true } },
      { heldOnRestore: true }, { delivery: {} },
    ]) {
      const raw = { ...item, ...changes };
      const row = restored({ [key]: [raw as QueuedPrompt] });
      expect(row.text).toBe(raw.text);
      expect(row.recall).toBeUndefined();
      expect(queuedRecall(row, target)).toBeUndefined();
    }
  });

  it('withholds generated and edited content even after returning to the original text', () => {
    const { store, item } = create();
    const altered = updateQueuedPrompt(store, 'one', item.id, 'Another version', target).store;
    const back = updateQueuedPrompt(altered, 'one', item.id, question, target).store;
    for (const candidate of [
      altered, back, create({ omitRecall: true }).store,
      create({ overrides: { subtask: true, agent: null, model: null } }).store,
      create({}, '/service:command argument').store, create({}, 'API_KEY=opaque').store,
      create({}, 'See @image.png [attachment 1 of 1, image]').store,
    ]) {
      expect(restored(candidate).recall).toBeUndefined();
      expect(queuedRecall(restored(candidate), target)).toBeUndefined();
    }
    const moved = create({ withdrawn: true });
    expect(restored(resumeWithdrawn(moved.store, target, [moved.item])).recall).toBeUndefined();
    const removal = removeForUndo(store, target, item.id)!;
    delete item.recall;
    expect(removal.restore(removal.next, target)).toBeUndefined();
  });

  it('uses a live quote receipt for the question only, without accepting saved or edited boundaries', () => {
    const quotes = [{ id: 'q', role: 'file-comment' as const, messageId: null, turnId: '',
      detail: 'example.ts:1-4', text: 'project only', comment: 'comment only' }];
    const { item, store } = create({ quotes });
    expect(item.text).toContain('project only');
    expect(queuedRecall(item, target)).toBe(question);
    expect(queuedRecall(restored(store), target)).toBeUndefined();
    const changed = updateQueuedPrompt(store, 'one', item.id, item.text + ' extra', target).store;
    expect(queuedRecall(changed[key]![0]!, target)).toBeUndefined();
    expect(queuedRecall(create({ quotes, omitRecall: true }).item, target)).toBeUndefined();
    expect(queuedRecall({ ...item }, target)).toBeUndefined();
    item.delivery = { attempt: 'a'.repeat(32), destination: target };
    expect(queuedRecall(item, target)).toBeUndefined();
    delete item.delivery;
    item.text += ' changed';
    expect(queuedRecall(item, target)).toBeUndefined();
  });

  it('preserves eligible new-chat messages only for the same workspace and an exact first-send receipt', () => {
    const { item, store } = create({ target: draft });
    const promoted = migrateNewThreadQueue(store, 'one', target);
    expect(queuedRecall(restored(promoted.store), target)).toBe(question);
    const unbound = migrateNewThreadQueue(store, 'one', { ...target, workspace: '/else' });
    expect(queuedRecall(restored(unbound.store), target)).toBeUndefined();
    const text = '  First message \n';
    const book = { entries: [{ workspace: draft.workspace, text, queue: [item] }] };
    for (const source of [text, item]) {
      const held = draftDelivery(book, draft.workspace, source, true)!.pending;
      const row = restored({ new: [held] }, null);
      expect(queuedRecall(row, draft)).toBe(typeof source === 'string' ? text.trim() : question);
    }
    expect(draftDelivery(book, draft.workspace, text)!.pending.recall).toBeUndefined();
  });
});
