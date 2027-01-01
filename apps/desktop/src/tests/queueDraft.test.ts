import { describe, expect, it } from 'vitest';
import {
  DRAFTS_STORAGE_KEY, draftForSessionId, draftStorageKey, loadDrafts, loadDraftState, MAX_DRAFT_LENGTH,
  saveDrafts, saveNamedDraft,
} from '../lib/drafts';
import {
  canReturnToDraft, enqueuePrompt, FOLLOWUPS_STORAGE_KEY, loadQueueStore, parseQueueStore,
  queueStorageKey, queuedQuestionStart, queuedRecall, resumeWithdrawn, saveQueueStore, updateQueuedPrompt,
  type EnqueueOptions, type QueuedPrompt, type QueueStore,
} from '../lib/followups';
import { moveToDraft } from '../lib/queueDraft';
import { queueDelivery } from '../lib/queueDelivery';
import { removeForUndo } from '../lib/queueUndo';
import {
  draftAt, loadWorkspaceDrafts, saveWorkspaceDrafts, WORKSPACE_DRAFTS_KEY, WorkspaceDraftQueues,
} from '../lib/workspaceDrafts';

const owner = { kind: 'chat', sessionId: 'one', createdAt: 1, workspace: '/demo' } as const;
const draft = { kind: 'draft', workspace: owner.workspace } as const;
const id = owner.sessionId;
const key = queueStorageKey(id);
const quoted = { role: 'review-comment' as const, id: 'q', text: 'Private context', detail: 'file.ts:2',
  messageId: null, turnId: '' };

function enqueue(text: string, store: QueueStore = {}, options: EnqueueOptions = {}) {
  const result = enqueuePrompt(store, options.target?.kind === 'draft' ? null : id, text, {
    typed: true, target: owner, now: 30, ...options,
  });
  if (!result.ok) throw Error('Invalid queue fixture');
  return result;
}

function fixture(text = 'Check these files 🔍', before = 'Original draft') {
  const values = new Map<string, string>();
  const storage = {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => { values.set(key, value); },
    removeItem: (key: string) => { values.delete(key); },
  };
  const first = enqueue('Remaining A');
  const { item, store } = enqueue(text, first.store);
  const tail = enqueue('Remaining B', store);
  const queue = tail.store;
  saveDrafts({ [draftStorageKey('other')]: 'Sibling', ...(before && { [draftStorageKey(id)]: before }) }, storage);
  saveQueueStore(queue, storage);
  const links = new WorkspaceDraftQueues();
  const move = (row: QueuedPrompt = item, source = queue) =>
    moveToDraft(owner, row, source, before, { entries: [] }, links, storage);
  const saved = () => draftForSessionId(loadDrafts(storage), id);
  const rows = () => loadQueueStore(storage)[key];
  return { values, storage, links, move, item, rows, saved, queue, before };
}

describe('return ordinary unsent input to the draft', () => {
  it.each([
    'Inspect @src/file.ts#4-9 ',
    '@session:10000000-1000-4000-8000-100000000002 ',
    'Check @docs/資料 file.txt#9- ',
    'Compare @toolbox:review to @src/review.ts ',
  ])('retains the authored separator after removing and undoing a queued mention %j', text => {
    const { queue, before, item, move, rows, saved } = fixture(text);
    const undo = removeForUndo(queue, owner, item.id)!;
    const restored = undo.restore(undo.next, owner)!;
    expect(restored[key].map(row => row.text)).toEqual(['Remaining A', text.trim(), 'Remaining B']);
    expect(restored[key][1]).toBe(item);
    expect(canReturnToDraft(item)).toBe(true);
    expect(queuedRecall(item, owner)).toBe(text.trim());
    expect(canReturnToDraft(rows()[1])).toBe(false);
    expect(move(item, restored)).toMatchObject({ text: before + '\n' + text });
    expect(saved() + 'next').toBe(before + '\n' + text + 'next');
    expect(rows().map(row => [row.text, row.heldOnRestore])).toEqual([
      ['Remaining A', true], ['Remaining B', true],
    ]);
  });

  it('keeps the separator through an explicit pause but never guesses a terminated query', () => {
    const text = 'Check @src/test.ts#5 ';
    const { queue, move, links, storage, saved } = fixture(text);
    const result = move(queue[key][0]);
    if (typeof result === 'string') throw Error(result);
    const active = resumeWithdrawn(result.queue, owner, result.queue[key]);
    expect(moveToDraft(owner, active[key][0], active, result.text, { entries: [] }, links, storage)).toBe('changed');
    expect(moveToDraft(owner, result.queue[key][0], result.queue, result.text, { entries: [] }, links, storage))
      .toMatchObject({ text: result.text + '\n' + text });
    expect(saved()).toBe(result.text + '\n' + text);
    for (const invalid of ['Check @', 'Check @ ', 'Check @src/test.ts', 'Check @partial',
      'Check @src/test.ts\n', 'Check @src/test.ts  ', 'Check @src/test.ts\t', ' Check @src/test.ts ']) {
      expect(canReturnToDraft(enqueue(invalid).item)).toBe(false);
    }
    const ineligible: EnqueueOptions[] = [{ typed: undefined }, { omitRecall: true }, { withdrawn: true },
      { quotes: [quoted] }, { overrides: { model: null, agent: 'build', subtask: false } }];
    for (const options of ineligible) {
      expect(canReturnToDraft(enqueue(text, {}, options).item)).toBe(false);
    }
  });

  it('counts the separator at the draft limit without touching a queue on overflow', () => {
    const text = 'Check @src/test.ts#4-9 ';
    const prefix = 'x'.repeat(MAX_DRAFT_LENGTH - text.length - 1);
    expect(fixture(text, prefix).move()).toMatchObject({ text: prefix + '\n' + text });
    const full = fixture(text, prefix + 'x');
    expect(full.move()).toBe('too-long');
    expect(full.saved()).toBe(prefix + 'x');
    expect(full.rows().map(row => row.text)).toEqual(['Remaining A', text.trim(), 'Remaining B']);
  });

  it('keeps a project draft separator in memory only until deliberately moved to the editor', () => {
    const { links, storage, values } = fixture();
    const text = 'Check @test/資料.ts#2-8 ';
    const { item, store } = enqueue(text, {}, { target: draft });
    const book = links.patch({ entries: [] }, draft.workspace, { queue: store.new });
    expect(saveWorkspaceDrafts(book, storage)).toBe(true);
    const saved = values.get(WORKSPACE_DRAFTS_KEY);
    expect(saved).toContain(JSON.stringify(item.text));
    expect(saved).not.toContain(JSON.stringify(text));
    const reloaded = loadWorkspaceDrafts(storage);
    expect(canReturnToDraft(draftAt(reloaded, draft.workspace)!.queue![0])).toBe(false);
    expect(moveToDraft(draft, item, store, '', book, links, storage)).toMatchObject({ text });
    expect(draftAt(loadWorkspaceDrafts(storage), draft.workspace)?.text).toBe(text);
  });

  it('does not transfer a terminated mention to a changed item, a different owner or regenerated text', () => {
    const { queue, item, saved, rows, before } = fixture('Check @src/test.ts#4 ');
    const recovered = removeForUndo(queue, owner, item.id)!;
    expect(recovered.restore(recovered.next, { ...owner, createdAt: owner.createdAt + 1 })).toBeUndefined();
    const edited = updateQueuedPrompt(queue, id, item.id, 'Check @src/test.ts#5', owner).store;
    const reset = updateQueuedPrompt(edited, id, item.id, item.text, owner).store;
    expect(canReturnToDraft(reset[key][1])).toBe(false);
    const removed = removeForUndo(queue, owner, item.id)!;
    item.text = 'Check @other.ts#9';
    expect(canReturnToDraft(item)).toBe(false);
    expect(removed.restore(removed.next, owner)).toBeUndefined();
    expect(rows()[1].text).toBe('Check @src/test.ts#4');
    expect(saved()).toBe(before);
  });

  it.each(['', 'Draft with spaces  ', 'Line one\n'])('appends once, parks the tail and keeps the hold after reload for %j', before => {
    const { move, rows, storage, saved, item } = fixture('Ask\n  中文', before);
    const text = (before && !before.endsWith('\n') ? before + '\n' : before) + item.text;
    const result = move();
    if (typeof result === 'string') throw Error(result);
    expect(saved()).toBe(text);
    expect(result.text).toBe(text);
    expect(draftForSessionId(loadDrafts(storage), 'other')).toBe('Sibling');
    expect(result.queue[key].every(canReturnToDraft)).toBe(true);
    const pending = rows();
    expect(pending.map(row => row.text)).toEqual(['Remaining A', 'Remaining B']);
    expect(pending.every(row => row.heldOnRestore && !canReturnToDraft(row))).toBe(true);
    expect(move()).toBe('changed');
    expect(saved()).toBe(text);
    const legacy = parseQueueStore({ version: 1, queues: {
      [key]: pending.map(({ id, text, target, createdAt, heldOnRestore }) => ({ id, text, target, createdAt, heldOnRestore })),
    } });
    expect(legacy[key].every(row => row.heldOnRestore && !canReturnToDraft(row))).toBe(true);
    const restored = { [key]: pending };
    expect(resumeWithdrawn(restored, owner, result.queue[key])).toBe(restored);
    const resumed = resumeWithdrawn(restored, owner, pending);
    expect(resumed[key].map(row => row.heldOnRestore)).toEqual([undefined, undefined]);
    expect(resumed[key].map(row => queuedRecall(row, owner))).toEqual(['Remaining A', 'Remaining B']);
    expect(resumed[key].some(canReturnToDraft)).toBe(false);
  });

  it('retains live comments and does not invent origin on a withdrawal or on a changed receipt', () => {
    const { move, storage, queue } = fixture();
    const quotedRow = enqueue('Useful question', queue, { quotes: [quoted] });
    const prior = enqueue('Withdrawn', quotedRow.store, { withdrawn: true });
    saveQueueStore(prior.store, storage);
    const next = move(undefined, prior.store);
    if (typeof next === 'string') throw Error(next);
    const pending = next.queue[key];
    const live = resumeWithdrawn(next.queue, owner, pending)[key];
    for (const rows of [pending, live]) {
      expect(queuedQuestionStart(rows[2], owner)).toBeGreaterThan(0);
      expect(queuedRecall(rows[2], owner)).toBe('Useful question');
      expect(rows.slice(2).some(canReturnToDraft)).toBe(false);
      expect(queuedRecall(rows[3], owner)).toBeUndefined();
    }
    expect(queuedRecall({ ...pending[0], heldOnRestore: undefined }, owner)).toBeUndefined();
    expect(queuedRecall({ ...live[0], heldOnRestore: true }, owner)).toBeUndefined();
    const delivery = queueDelivery(next.queue, pending[0], owner)!;
    const undo = removeForUndo(next.queue, owner, pending[0].id)!;
    delete pending[0].heldOnRestore;
    expect(delivery.settle(delivery.next, 'accepted')).toBeUndefined();
    expect(undo.restore(undo.next, owner)).toBeUndefined();
  });

  it('requires an exact live unmodified plain row even with a structurally valid recall marker', () => {
    const { move, item, queue, storage, rows } = fixture();
    const altered = updateQueuedPrompt(queue, id, item.id, 'Edited', owner).store;
    const same = updateQueuedPrompt(altered, id, item.id, item.text, owner).store;
    for (const row of [
      { ...item }, rows()[1], same[key][1], enqueue('/custom value').item, enqueue('SECRET=demo').item,
      enqueue('Inspect @partial').item, enqueue('Quoted context:\n> note').item,
      enqueue('Generated', {}, { typed: undefined }).item, enqueue('Generated', {}, { omitRecall: true }).item,
      enqueue('Command', {}, { overrides: { model: null, agent: 'build', subtask: false } }).item,
      enqueue('Question', {}, { quotes: [quoted] }).item, enqueue('Taken', {}, { withdrawn: true }).item,
    ]) expect(canReturnToDraft(row)).toBe(false);
    const delivery = queueDelivery(queue, queue[key][0], owner)!;
    expect(move(item, delivery.next)).toBe('changed');
    expect(move(item, { [key]: [item, item] })).toBe('changed');
    item.text = 'Replaced';
    saveQueueStore(queue, storage);
    expect(move()).toBe('changed');
    expect(canReturnToDraft(item)).toBe(false);
  });

  it('checks exact size after joining without absorbing sensitive context or commands', () => {
    for (const draft of ['/command detail', '!run', 'A\nToken=example', 'Quoted context:\n> private']) {
      const { move, saved, rows } = fixture('Question', draft);
      expect(move()).toBe('changed');
      expect(saved()).toBe(draft);
      expect(rows()).toHaveLength(3);
    }
    const long = 'x'.repeat(MAX_DRAFT_LENGTH - 2);
    const full = fixture(long, 'A');
    expect(full.move()).toMatchObject({ text: 'A\n' + long });
    const tooBig = fixture(long, 'AB');
    expect(tooBig.move()).toBe('too-long');
    expect(tooBig.saved()).toBe('AB');
    expect(tooBig.rows()).toHaveLength(3);
  });

  it.each(['hold', 'draft', 'queue', 'concurrent draft', 'concurrent queue', 'uncertain'])(
    'keeps both texts and never rolls back a competing %s write', failure => {
      const { storage, values, move, before, rows, saved, item } = fixture();
      const write = storage.setItem;
      storage.setItem = (slot, value) => {
        if (slot === DRAFTS_STORAGE_KEY) {
          if (failure === 'draft') throw Error('Draft rejected');
          write(slot, value);
          return;
        }
        if (failure === 'hold') throw Error('Hold rejected');
        if (JSON.parse(value).queues[key]?.length === 3) return write(slot, value);
        if (failure === 'uncertain') write(slot, value);
        if (failure === 'concurrent draft') {
          const raw = JSON.parse(values.get(DRAFTS_STORAGE_KEY)!);
          raw.drafts[draftStorageKey(id)] = 'Other window';
          write(DRAFTS_STORAGE_KEY, JSON.stringify(raw));
        }
        if (failure === 'concurrent queue') {
          const raw = JSON.parse(values.get(FOLLOWUPS_STORAGE_KEY)!);
          raw.queues[key].reverse();
          write(FOLLOWUPS_STORAGE_KEY, JSON.stringify(raw));
        }
        throw Error('Queue write not confirmed');
      };
      const definite = failure === 'queue' || failure === 'draft' || failure === 'hold';
      expect(move()).toBe(definite ? 'changed' : 'review');
      expect(saved()).toBe(definite ? before : failure === 'concurrent draft' ? 'Other window' : before + '\n' + item.text);
      expect(rows().map(row => row.text)).toEqual(failure === 'uncertain' ? ['Remaining A', 'Remaining B'] :
        failure === 'concurrent queue' ? ['Remaining B', item.text, 'Remaining A'] : ['Remaining A', item.text, 'Remaining B']);
      expect(rows().every(row => !!row.heldOnRestore === !definite)).toBe(true);
    },
  );

  it('keeps at least one saved copy at every interruption point and pauses all work before the draft changes', () => {
    const { move, storage, item, rows, saved, before } = fixture();
    const write = storage.setItem;
    const stages: [number, string, boolean][] = [];
    storage.setItem = (key, value) => {
      write(key, value);
      stages.push([rows().length, saved(), rows().every(row => !!row.heldOnRestore)]);
    };
    expect(move()).toMatchObject({ text: before + '\n' + item.text });
    expect(stages).toEqual([
      [3, before, true], [3, before + '\n' + item.text, true], [2, before + '\n' + item.text, true],
    ]);
  });

  it('restores the paused row if another window replaces the destination after removal', () => {
    const { move, storage, rows, saved, item, values } = fixture();
    const write = storage.setItem;
    storage.setItem = (slot, value) => {
      write(slot, value);
      if (slot !== FOLLOWUPS_STORAGE_KEY || rows().length !== 2) return;
      const raw = JSON.parse(values.get(DRAFTS_STORAGE_KEY)!);
      raw.drafts[draftStorageKey(id)] = 'Other window';
      write(DRAFTS_STORAGE_KEY, JSON.stringify(raw));
    };
    expect(move()).toBe('review');
    expect(saved()).toBe('Other window');
    expect(rows()[1].text).toBe(item.text);
    expect(rows().every(row => row.heldOnRestore)).toBe(true);
  });

  it('binds a returned question to its reviewed chat and refuses a matching replacement', () => {
    const { storage, move, before, values } = fixture();
    const separate = fixture();
    expect(typeof move()).toBe('object');
    expect(loadDraftState(storage).owners.get(id)).toEqual(owner);
    const other = { ...owner, createdAt: 17 };
    expect(saveNamedDraft(id, before, 'Edited', loadDrafts(separate.storage), separate.storage, other)).toBe(true);
    expect(saveNamedDraft(id, 'Edited', before, loadDrafts(separate.storage), separate.storage, other)).toBe(true);
    const original = new Map(separate.values);
    expect(separate.move()).toBe('changed');
    expect(separate.values).toEqual(original);
    expect(values.get(FOLLOWUPS_STORAGE_KEY)).not.toBe(original.get(FOLLOWUPS_STORAGE_KEY));
  });

  it.each([false, true])('restores the original owner on a failed queue write (bound=%s)', bound => {
    const { storage, before, move } = fixture();
    if (bound) {
      expect(saveNamedDraft(id, before, 'Edited', loadDrafts(storage), storage, owner)).toBe(true);
      expect(saveNamedDraft(id, 'Edited', before, loadDrafts(storage), storage, owner)).toBe(true);
    }
    const original = loadDraftState(storage);
    const write = storage.setItem;
    storage.setItem = (slot, value) => {
      if (slot === FOLLOWUPS_STORAGE_KEY && JSON.parse(value).queues[key]?.length === 2) throw Error('Write refused');
      write(slot, value);
    };
    expect(move()).toBe('changed');
    expect(loadDraftState(storage)).toEqual(original);
  });

  it('rejects a changed owner or store before publishing any partial draft', () => {
    const { item, queue, storage, move, links, values, before } = fixture();
    const snapshot = new Map(values);
    for (const changed of [{ ...owner, workspace: '/else' }, { ...owner, createdAt: 2 }]) {
      expect(moveToDraft(changed, item, queue, before, { entries: [] }, links, storage)).toBe('changed');
    }
    expect(values).toEqual(snapshot);
    for (const key of [FOLLOWUPS_STORAGE_KEY, DRAFTS_STORAGE_KEY]) {
      const raw = values.get(key)!;
      values.set(key, raw + ' ');
      const previous = new Map(values);
      expect(move()).toBe('changed');
      expect(values).toEqual(previous);
      values.set(key, raw);
    }
  });

  it('moves a new-thread row in one write, preserving siblings, choices and exact live identities', () => {
    const { links, storage, values } = fixture();
    const first = enqueue('New text', {}, { target: draft });
    const { store, item } = enqueue('Later', first.store, { target: draft });
    const book = links.patch({ entries: [{ workspace: '/other', text: 'Other project' }] }, draft.workspace, {
      text: 'Project', access: 'ask', queue: store.new,
    });
    expect(saveWorkspaceDrafts(book, storage)).toBe(true);
    const initial = values.get(WORKSPACE_DRAFTS_KEY)!;
    const move = () => moveToDraft(draft, first.item, store, 'Project', book, links, storage);
    const write = storage.setItem;
    let attempts = 0;
    storage.setItem = (key, value) => {
      expect(key).toBe(WORKSPACE_DRAFTS_KEY);
      attempts++;
      if (attempts === 1) throw Error('Quota exceeded');
      write(key, value);
    };
    values.set(WORKSPACE_DRAFTS_KEY, initial + ' ');
    expect(move()).toBe('changed');
    expect(attempts).toBe(0);
    values.set(WORKSPACE_DRAFTS_KEY, initial);
    expect(move()).toBe('changed');
    expect(values.get(WORKSPACE_DRAFTS_KEY)).toBe(initial);
    const result = move();
    if (typeof result === 'string' || !('book' in result)) throw Error('Missing book');
    expect(links.project(draftAt(result.book, draft.workspace))?.[0]).toBe(item);
    expect(attempts).toBe(2);
    const saved = loadWorkspaceDrafts(storage);
    expect(draftAt(saved, '/other')?.text).toBe('Other project');
    expect(draftAt(saved, draft.workspace)).toMatchObject({
      access: 'ask', text: 'Project\nNew text', held: true, queue: [{ text: 'Later' }],
    });
    expect(canReturnToDraft(draftAt(saved, draft.workspace)!.queue![0])).toBe(false);
  });
});
