// Queued follow-ups (T23): per-session FIFO queue store, defensive
// persistence, new-thread migration, auto-drain / Stop decisions, Alt+Enter
// submit semantics and drafts/history interactions.
import { describe, expect, it } from 'vitest';
import { session } from './fixtures';
import { composePromptWithQuotes } from '../lib/messageQuotes';
import {
  AUTO_DRAIN_STOP_REASONS,
  FOLLOWUPS_STORAGE_KEY,
  MAX_QUEUE_BUCKETS,
  MAX_QUEUE_ITEMS,
  MAX_QUEUE_PROMPT_LENGTH,
  NEW_THREAD_QUEUE_KEY,
  classifySteerFailure,
  clearQueuedPrompts,
  displayedQueueTarget,
  hiddenQueueTarget,
  queueTarget,
  sameQueueTarget,
  enqueuePrompt,
  isQueueBucketKey,
  loadQueueStore,
  migrateNewThreadQueue,
  moveQueuedPrompt,
  parseQueueStore,
  queueForSession,
  queuePreview,
  queueStorageKey,
  removeQueuedPrompt,
  resolveComposerSubmitAction,
  restoreQueuedPrompt,
  saveQueueStore,
  savedQueueEditConflict,
  shouldAutoDrainFollowUp,
  updateQueuedPrompt,
  type AutoDrainInput,
  type ComposerSubmitInput,
  type FollowUpStorage,
  type QueueStore,
  type QueuedPrompt,
} from '../lib/followups';
import {
  DRAFTS_STORAGE_KEY,
  PROMPT_HISTORY_STORAGE_KEY,
  clearDraftEntry,
  draftForSessionId,
  draftStorageKey,
  loadDrafts,
  loadPromptHistory,
  recordPrompt,
  saveDrafts,
  savePromptHistory,
  setDraftEntry,
  type ComposerStorage,
} from '../lib/drafts';

function memoryStorage(
  initial: Record<string, string> = {},
): ComposerStorage & { data: Map<string, string> } {
  const data = new Map(Object.entries(initial));
  return {
    data,
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => {
      data.set(key, value);
    },
  };
}

it('preserves live quote and note hints until an edit or persistence, with the same send payload', () => {
  const storage = memoryStorage();
  const prompt = '   🖊️ Revisit\nthis issue  ';
  const quote = { role: 'browser' as const, detail: 'docs.example', id: 'b', turnId: '',
    messageId: null, text: 'Evidence'.repeat(100), comment: 'A precise note' };
  const queued = enqueuePrompt({}, null, prompt, { quotes: [quote], id: 'q', now: 123 });
  if (!queued.ok) throw new Error('Expected queue admission.');
  expect(queued.item.text).toBe(composePromptWithQuotes(prompt, [quote]).trim());
  expect(queued.item.quotePreview).toMatchObject({ source: 'Browser · docs.example · A precise note', count: 1 });
  expect(queued.item.text.slice(queued.item.quotePreview!.offset)).toBe(prompt.trim());
  const moved = migrateNewThreadQueue(queued.store, 's1');
  expect(queueForSession(moved.store, 's1')[0].quotePreview).toEqual(queued.item.quotePreview);
  const edited = updateQueuedPrompt(moved.store, 's1', 'q', 'New text');
  expect(queueForSession(edited.store, 's1')[0]).toEqual(item('q', 'New text', 123));
  expect(saveQueueStore(moved.store, storage)).toBe(true);
  expect(storage.getItem(FOLLOWUPS_STORAGE_KEY)).not.toContain('quotePreview');
  expect(queueForSession(loadQueueStore(storage), 's1')[0]).toEqual(item('q', queued.item.text, 123));
  const typed = enqueuePrompt({}, null, queued.item.text);
  expect(typed.ok && typed.item.quotePreview).toBeUndefined();
  const imported = parseQueueStore({ version: 1, queues: { new: [queued.item] } });
  expect(imported.new[0].quotePreview).toBeUndefined();
  expect(enqueuePrompt({}, null, '/secret A', { quotes: [quote] }).ok).toBe(false);
});

function item(id: string, text: string, createdAt = 1000): QueuedPrompt {
  return { id, text, createdAt };
}

function storeWith(sessionId: string | null, ...items: QueuedPrompt[]): QueueStore {
  return { [queueStorageKey(sessionId)]: items };
}

function ids(store: QueueStore, sessionId: string | null): string[] {
  return queueForSession(store, sessionId).map((entry) => entry.id);
}

describe('read-only queue edit conflicts', () => {
  const target = { kind: 'chat', workspace: 'C:\\Work', sessionId: 'one', createdAt: 42 } as const;
  const other = { ...target, sessionId: 'two' };
  const row = { ...item('local', 'Original'), target };
  const next = { ...item('next', 'Second'), target };
  const peer = { ...item('local', 'Private peer text'), target: other };
  const current = storeWith('one', row, next);
  const changed = (...rows: QueuedPrompt[]) => storeWith('one', ...rows);

  function inspect(saved: QueueStore) {
    const storage = memoryStorage();
    expect(saveQueueStore(saved, storage)).toBe(true);
    const before = storage.data.get(FOLLOWUPS_STORAGE_KEY);
    const result = savedQueueEditConflict(current, row, target, {
      getItem: storage.getItem,
      setItem() { throw new Error('Unexpected mutation'); },
    });
    expect(storage.data.get(FOLLOWUPS_STORAGE_KEY)).toBe(before);
    return result;
  }

  it('distinguishes a changed or absent saved prompt without disclosing its replacement', () => {
    expect(inspect(changed({ ...row, text: 'Private peer text' }, next))).toBe('text');
    expect(inspect({ ...changed(next), ...storeWith('two', peer) })).toBe('absent');
    expect(inspect({})).toBe('absent');
    expect(inspect(changed(next, row))).toBe('queue');
    expect(inspect(changed(row, { ...next, heldOnRestore: true }))).toBe('queue');
    expect(inspect({ ...current, ...storeWith('two', peer) })).toBe('other');
    expect(inspect(current)).toBeUndefined();
  });

  it('declines conflicting identities, pending deliveries and old queue entries', () => {
    for (const modified of [
      { ...row, createdAt: row.createdAt + 1 },
      { ...row, target: undefined },
      { ...row, target: { ...target, createdAt: target.createdAt + 1 } },
      { ...row, target: { ...target, workspace: 'C:/Work' } },
      { ...row, target: undefined, delivery: { destination: target, attempt: 'a'.repeat(32) } },
    ]) expect(inspect(changed({ ...modified, text: 'Replacement' }, next))).toBeUndefined();
    expect(inspect(changed({ ...next, target: undefined }))).toBeUndefined();
    expect(inspect({ ...current, ...storeWith('two', { ...peer, target: undefined }) })).toBeUndefined();
  });

  it('ignores missing, malformed, noncanonical or changing storage and a detached editor', () => {
    const storage = memoryStorage();
    expect(saveQueueStore({}, storage)).toBe(true);
    const exact = storage.getItem(FOLLOWUPS_STORAGE_KEY)!;
    const check = (getItem: FollowUpStorage['getItem']) =>
      savedQueueEditConflict(current, row, target, { getItem, setItem: storage.setItem });
    for (const raw of [null, '!', '{}', exact + ' ', exact.replace('queues', 'legacy')]) {
      expect(check(() => raw)).toBeUndefined();
    }
    let reads = 0;
    expect(check(() => ++reads === 1 ? exact : null)).toBeUndefined();
    expect(reads).toBe(2);
    expect(check(() => { throw Error('Unavailable'); })).toBeUndefined();
    expect(savedQueueEditConflict(current, { ...row }, target, storage)).toBeUndefined();
    expect(savedQueueEditConflict(current, row, { kind: 'draft', workspace: target.workspace }, storage)).toBeUndefined();
  });
});

function autoInput(overrides: Partial<AutoDrainInput> = {}): AutoDrainInput {
  return {
    reason: 'completed',
    queueCount: 1,
    sessionActive: true,
    manualStop: false,
    busy: false,
    cancelling: false,
    resyncing: false,
    permissionPending: false,
    ...overrides,
  };
}

function submitInput(overrides: Partial<ComposerSubmitInput> = {}): ComposerSubmitInput {
  return {
    key: 'Enter',
    shiftKey: false,
    altKey: false,
    metaOrCtrl: false,
    busy: false,
    locked: false,
    hasText: true,
    ...overrides,
  };
}

describe('queue buckets and keys', () => {
  it('keys per session and keeps the new-thread bucket separate', () => {
    expect(FOLLOWUPS_STORAGE_KEY).toBe('truongcode.composer.queue.v1');
    expect(NEW_THREAD_QUEUE_KEY).toBe('new');
    expect(queueStorageKey('abc')).toBe('session:abc');
    expect(queueStorageKey('  abc  ')).toBe('session:abc');
    expect(queueStorageKey(null)).toBe('new');
    expect(queueStorageKey(undefined)).toBe('new');
    expect(queueStorageKey('')).toBe('new');
    expect(queueStorageKey('   ')).toBe('new');
    expect(queueStorageKey('abc')).not.toBe(queueStorageKey('def'));
    // A session can never collide with the new-thread bucket.
    expect(queueStorageKey('new')).toBe('session:new');
  });

  it('accepts only `new` and non-empty `session:<id>` bucket keys', () => {
    expect(isQueueBucketKey('new')).toBe(true);
    expect(isQueueBucketKey(' session:s1 ')).toBe(true);
    expect(isQueueBucketKey('session:')).toBe(false);
    expect(isQueueBucketKey('session:   ')).toBe(false);
    expect(isQueueBucketKey('draft:s1')).toBe(false);
    expect(isQueueBucketKey('')).toBe(false);
  });

  it('reads a session bucket (or the new-thread bucket) and defaults to empty', () => {
    const store: QueueStore = {
      new: [item('n1', 'new prompt')],
      'session:a': [item('a1', 'a prompt')],
    };
    expect(queueForSession(store, null).map((entry) => entry.id)).toEqual(['n1']);
    expect(queueForSession(store, 'a').map((entry) => entry.id)).toEqual(['a1']);
    expect(queueForSession(store, 'missing')).toEqual([]);
    expect(queueForSession({}, undefined)).toEqual([]);
  });

  it('keeps per-session queues independent', () => {
    let store: QueueStore = {};
    const first = enqueuePrompt(store, 'a', 'for a', { id: 'a1', now: 1 });
    expect(first.ok).toBe(true);
    if (!first.ok) return;
    store = first.store;
    const second = enqueuePrompt(store, 'b', 'for b', { id: 'b1', now: 2 });
    expect(second.ok).toBe(true);
    if (!second.ok) return;
    store = second.store;
    const third = enqueuePrompt(store, null, 'for new', { id: 'n1', now: 3 });
    expect(third.ok).toBe(true);
    if (!third.ok) return;
    store = third.store;
    expect(ids(store, 'a')).toEqual(['a1']);
    expect(ids(store, 'b')).toEqual(['b1']);
    expect(ids(store, null)).toEqual(['n1']);
    expect(removeQueuedPrompt(store, 'a', 'a1')).toEqual({
      'session:b': [item('b1', 'for b', 2)],
      new: [item('n1', 'for new', 3)],
    });
  });
});

describe('enqueue', () => {
  it('appends trimmed prompts in FIFO order with ids and timestamps', () => {
    let store = storeWith('s1', item('q1', 'first', 10));
    const result = enqueuePrompt(store, 's1', '  second\n  line  ', { id: 'q2', now: 20 });
    expect(result.ok).toBe(true);
    if (!result.ok) return;
    store = result.store;
    expect(result.item).toEqual({ id: 'q2', text: 'second\n  line', createdAt: 20 });
    expect(queueForSession(store, 's1')).toEqual([
      item('q1', 'first', 10),
      item('q2', 'second\n  line', 20),
    ]);
    // Input store is never mutated.
    expect(storeWith('s1', item('q1', 'first', 10))).toEqual({
      'session:s1': [item('q1', 'first', 10)],
    });
  });

  it('generates unique ids even with the same timestamp', () => {
    let store: QueueStore = {};
    const seen = new Set<string>();
    for (let index = 0; index < 5; index += 1) {
      const result = enqueuePrompt(store, 's1', `prompt ${index}`, { now: 42 });
      expect(result.ok).toBe(true);
      if (!result.ok) return;
      store = result.store;
      seen.add(result.item.id);
    }
    expect(seen.size).toBe(5);
    expect(queueForSession(store, 's1')).toHaveLength(5);
    // A caller-provided id that already exists falls back to a fresh one.
    const duplicate = enqueuePrompt(store, 's1', 'dupe', { id: [...seen][0], now: 42 });
    expect(duplicate.ok).toBe(true);
    if (!duplicate.ok) return;
    expect(seen.has(duplicate.item.id)).toBe(false);
  });

  it('rejects empty, oversized and full queues without changing the store', () => {
    const store = storeWith('s1', item('q1', 'one'));
    for (const blank of ['', '   ', '\n\t ']) {
      const empty = enqueuePrompt(store, 's1', blank);
      expect(empty).toMatchObject({ ok: false, reason: 'empty' });
      expect(empty.store).toBe(store);
    }
    const tooLong = enqueuePrompt(store, 's1', 'x'.repeat(MAX_QUEUE_PROMPT_LENGTH + 1));
    expect(tooLong).toMatchObject({ ok: false, reason: 'too-long' });
    expect(tooLong.store).toBe(store);
    // The boundary length is accepted.
    const boundary = enqueuePrompt(store, 's1', 'x'.repeat(MAX_QUEUE_PROMPT_LENGTH), {
      id: 'boundary',
    });
    expect(boundary.ok).toBe(true);
    if (!boundary.ok) return;
    expect(boundary.item.text).toHaveLength(MAX_QUEUE_PROMPT_LENGTH);
  });

  it('caps each queue at MAX_QUEUE_ITEMS (20)', () => {
    expect(MAX_QUEUE_ITEMS).toBe(20);
    let store: QueueStore = {};
    for (let index = 0; index < MAX_QUEUE_ITEMS; index += 1) {
      const result = enqueuePrompt(store, 's1', `prompt ${index}`, {
        id: `q${index}`,
        now: index,
      });
      expect(result.ok).toBe(true);
      if (!result.ok) return;
      store = result.store;
    }
    expect(queueForSession(store, 's1')).toHaveLength(MAX_QUEUE_ITEMS);
    const overflow = enqueuePrompt(store, 's1', 'one too many');
    expect(overflow).toMatchObject({ ok: false, reason: 'full' });
    expect(overflow.store).toBe(store);
    // Another session still has room.
    const other = enqueuePrompt(store, 's2', 'room here', { id: 'other' });
    expect(other.ok).toBe(true);
  });
});

describe('queue priority', () => {
  it('prepends only to the selected bucket, keeps command metadata and leaves scroll intent out of storage', () => {
    const store = { ...storeWith('one', item('tail', 'old')), ...storeWith('two', item('keep', 'other')) };
    const overrides = { agent: 'build', model: null, subtask: false };
    const result = enqueuePrompt(store, 'one', ' before ', {
      id: 'head', position: 'first', inPlace: true, now: 123, overrides,
    });
    expect(result.ok).toBe(true);
    expect(ids(result.store, 'one')).toEqual(['head', 'tail']);
    expect(ids(store, 'one')).toEqual(['tail']);
    expect(result.store['session:two']).toBe(store['session:two']);
    const head = queueForSession(result.store, 'one')[0]!;
    expect(head).toMatchObject({ text: 'before', createdAt: 123, overrides, inPlace: true });
    const pending = removeQueuedPrompt(result.store, 'one', head.id);
    expect(restoreQueuedPrompt(pending, 'one', head)).toEqual(result.store);
    const storage = memoryStorage();
    expect(saveQueueStore(result.store, storage)).toBe(true);
    const saved = queueForSession(loadQueueStore(storage), 'one');
    expect(saved.map((entry) => entry.id)).toEqual(['head', 'tail']);
    expect(saved[0]?.overrides).toEqual(overrides);
    expect(saved[0]?.inPlace).toBeUndefined();
  });

  it('keeps every pending item if a priority request cannot be admitted', () => {
    const store = storeWith('full', ...Array.from({ length: MAX_QUEUE_ITEMS }, (_, i) => item(String(i), 'saved')));
    for (const [text, reason] of [['new', 'full'], ['  ', 'empty'], ['a'.repeat(MAX_QUEUE_PROMPT_LENGTH + 1), 'too-long']]) {
      const result = enqueuePrompt(store, 'full', text, { position: 'first' });
      expect(result).toMatchObject({ ok: false, reason });
      expect(result.store).toBe(store);
    }
  });
});

describe('remove, clear and restore', () => {
  it('removes one prompt by id, preserving order and other sessions', () => {
    const store: QueueStore = {
      'session:s1': [item('q1', 'one'), item('q2', 'two'), item('q3', 'three')],
      'session:s2': [item('x1', 'other')],
    };
    const removed = removeQueuedPrompt(store, 's1', 'q2');
    expect(ids(removed, 's1')).toEqual(['q1', 'q3']);
    expect(ids(removed, 's2')).toEqual(['x1']);
    expect(removeQueuedPrompt(removed, 's1', 'missing')).toBe(removed);
    // Removing the last item drops the empty bucket entirely.
    const emptied = removeQueuedPrompt({ new: [item('n1', 'only')] }, null, 'n1');
    expect(emptied).toEqual({});
    expect(Object.prototype.hasOwnProperty.call(emptied, 'new')).toBe(false);
  });

  it('clears one session without touching the others', () => {
    const store: QueueStore = {
      'session:s1': [item('q1', 'one')],
      'session:s2': [item('x1', 'other')],
      new: [item('n1', 'new')],
    };
    const cleared = clearQueuedPrompts(store, 's1');
    expect(queueForSession(cleared, 's1')).toEqual([]);
    expect(ids(cleared, 's2')).toEqual(['x1']);
    expect(ids(cleared, null)).toEqual(['n1']);
    expect(clearQueuedPrompts(cleared, 's1')).toBe(cleared);
  });

  it('restores a failed prompt at the head, deduplicating and capping', () => {
    const store = storeWith('s1', item('q2', 'two'), item('q3', 'three'));
    const restored = restoreQueuedPrompt(store, 's1', item('q1', 'one'));
    expect(ids(restored, 's1')).toEqual(['q1', 'q2', 'q3']);
    expect(restoreQueuedPrompt(restored, 's1', item('q2', 'two'))).toBe(restored);
    // Restoring never grows a bucket past the cap.
    let full: QueueStore = {};
    for (let index = 0; index < MAX_QUEUE_ITEMS; index += 1) {
      const result = enqueuePrompt(full, 's1', `p${index}`, { id: `q${index}` });
      if (result.ok) full = result.store;
    }
    const overflow = restoreQueuedPrompt(full, 's1', item('q-failed', 'failed'));
    expect(queueForSession(overflow, 's1')).toHaveLength(MAX_QUEUE_ITEMS);
    expect(ids(overflow, 's1')[0]).toBe('q-failed');
  });
});

describe('edit in place', () => {
  it('replaces text, trims it and keeps identity/position/timestamp', () => {
    const store = storeWith('s1', item('q1', 'one', 1), item('q2', 'two', 2));
    const result = updateQueuedPrompt(store, 's1', 'q2', '  edited\nline  ');
    expect(result.ok).toBe(true);
    expect(result.store).not.toBe(store);
    expect(queueForSession(result.store, 's1')).toEqual([
      item('q1', 'one', 1),
      item('q2', 'edited\nline', 2),
    ]);
  });

  it('treats an unchanged edit as a no-op and rejects invalid edits', () => {
    const store = storeWith('s1', item('q1', 'one', 1));
    const unchanged = updateQueuedPrompt(store, 's1', 'q1', ' one ');
    expect(unchanged).toEqual({ ok: true, store });
    expect(unchanged.store).toBe(store);
    for (const blank of ['', '   ']) {
      const empty = updateQueuedPrompt(store, 's1', 'q1', blank);
      expect(empty).toMatchObject({ ok: false, reason: 'empty' });
      expect(empty.store).toBe(store);
    }
    const tooLong = updateQueuedPrompt(store, 's1', 'q1', 'x'.repeat(MAX_QUEUE_PROMPT_LENGTH + 1));
    expect(tooLong).toMatchObject({ ok: false, reason: 'too-long' });
    expect(tooLong.store).toBe(store);
    const missing = updateQueuedPrompt(store, 's1', 'nope', 'edited');
    expect(missing).toMatchObject({ ok: false, reason: 'missing' });
    expect(missing.store).toBe(store);
    // Editing a different session's item cannot reach this bucket.
    expect(updateQueuedPrompt(store, 's2', 'q1', 'edited')).toMatchObject({
      ok: false,
      reason: 'missing',
    });
  });
});

describe('reorder', () => {
  const store = storeWith(
    's1',
    item('q1', 'one'),
    item('q2', 'two'),
    item('q3', 'three'),
  );

  it('moves an item one slot up or down', () => {
    const up = moveQueuedPrompt(store, 's1', 'q3', 'up');
    expect(ids(up, 's1')).toEqual(['q1', 'q3', 'q2']);
    const down = moveQueuedPrompt(store, 's1', 'q1', 'down');
    expect(ids(down, 's1')).toEqual(['q2', 'q1', 'q3']);
    expect(queueForSession(up, 's1')[1]).toEqual(item('q3', 'three'));
  });

  it('is a no-op at the ends or for unknown ids/sessions', () => {
    expect(moveQueuedPrompt(store, 's1', 'q1', 'up')).toBe(store);
    expect(moveQueuedPrompt(store, 's1', 'q3', 'down')).toBe(store);
    expect(moveQueuedPrompt(store, 's1', 'missing', 'up')).toBe(store);
    expect(moveQueuedPrompt(store, 's2', 'q1', 'down')).toBe(store);
    expect(moveQueuedPrompt(storeWith('s1', item('only', 'only')), 's1', 'only', 'up')).toEqual(
      storeWith('s1', item('only', 'only')),
    );
  });
});

describe('validated persistence', () => {
  it('round-trips the versioned queue store through storage', () => {
    const storage = memoryStorage();
    let store: QueueStore = {};
    const first = enqueuePrompt(store, 's1', 'first prompt', { id: 'q1', now: 10 });
    if (!first.ok) throw new Error('enqueue failed');
    store = first.store;
    const second = enqueuePrompt(store, null, 'new-thread prompt', { id: 'n1', now: 20 });
    if (!second.ok) throw new Error('enqueue failed');
    store = second.store;
    expect(saveQueueStore(store, storage)).toBe(true);
    const raw = storage.data.get(FOLLOWUPS_STORAGE_KEY);
    expect(raw).toBeDefined();
    expect(JSON.parse(raw ?? '{}')).toEqual({
      version: 1,
      queues: {
        'session:s1': [item('q1', 'first prompt', 10)],
        new: [item('n1', 'new-thread prompt', 20)],
      },
    });
    expect(loadQueueStore(storage)).toEqual(store);
  });

  it('loads an empty store for missing, blank or corrupt storage', () => {
    expect(loadQueueStore(memoryStorage())).toEqual({});
    expect(loadQueueStore(memoryStorage({ [FOLLOWUPS_STORAGE_KEY]: '   ' }))).toEqual({});
    expect(loadQueueStore(memoryStorage({ [FOLLOWUPS_STORAGE_KEY]: 'not json' }))).toEqual({});
    expect(loadQueueStore(memoryStorage({ [FOLLOWUPS_STORAGE_KEY]: 'null' }))).toEqual({});
    expect(loadQueueStore(memoryStorage({ [FOLLOWUPS_STORAGE_KEY]: '[]' }))).toEqual({});
    expect(parseQueueStore({ version: 2, queues: {} })).toEqual({});
    expect(parseQueueStore({ version: 1, queues: [] })).toEqual({});
    expect(parseQueueStore({ version: 1, queues: 'nope' })).toEqual({});
    expect(parseQueueStore(null)).toEqual({});
    expect(parseQueueStore({ version: 1, queues: { new: 'nope', 'session:x': [] } })).toEqual({});
  });

  it('drops invalid items, keys, duplicates, oversized text and overflow on read', () => {
    const raw = {
      version: 1,
      queues: {
        new: [
          null,
          'string',
          { id: '', text: 'missing id' },
          { id: 'empty-text', text: '   ' },
          { id: 'huge', text: 'x'.repeat(MAX_QUEUE_PROMPT_LENGTH + 1) },
          { id: 'ok', text: '  kept  ', createdAt: 123.9 },
          { id: 'ok', text: 'duplicate id' },
          { id: 'bad-time', text: 'time falls back', createdAt: 'soon' },
        ],
        'session:s1': [{ id: 'a', text: 'a' }, { id: 'b', text: 'b' }],
        'not-a-bucket': [{ id: 'x', text: 'x' }],
        'session:': [{ id: 'y', text: 'y' }],
        'session:empty': [{ id: 'z', text: '' }],
      },
    };
    const parsed = parseQueueStore(raw);
    expect(Object.keys(parsed).sort()).toEqual(['new', 'session:s1']);
    expect(queueForSession(parsed, null)).toEqual([
      item('ok', 'kept', 123),
      item('bad-time', 'time falls back', 0),
    ]);
    expect(ids(parsed, 's1')).toEqual(['a', 'b']);
  });

  it('caps items per bucket and buckets per store when reading', () => {
    const items = Array.from({ length: MAX_QUEUE_ITEMS + 5 }, (_, index) => ({
      id: `q${index}`,
      text: `prompt ${index}`,
    }));
    const buckets: Record<string, unknown> = {};
    for (let index = 0; index < MAX_QUEUE_BUCKETS + 4; index += 1) {
      buckets[`session:s${index}`] = items;
    }
    const parsed = parseQueueStore({ version: 1, queues: buckets });
    expect(Object.keys(parsed)).toHaveLength(MAX_QUEUE_BUCKETS);
    expect(Object.keys(parsed)[0]).toBe('session:s4');
    expect(queueForSession(parsed, 's4')).toHaveLength(MAX_QUEUE_ITEMS);
    expect(queueForSession(parsed, 's0')).toEqual([]);
  });

  it('prunes the oldest bucket when a new session bucket overflows the cap', () => {
    let store: QueueStore = {};
    for (let index = 0; index < MAX_QUEUE_BUCKETS + 2; index += 1) {
      const result = enqueuePrompt(store, `s${index}`, `prompt ${index}`, {
        id: `q${index}`,
      });
      expect(result.ok).toBe(true);
      if (!result.ok) return;
      store = result.store;
    }
    expect(Object.keys(store)).toHaveLength(MAX_QUEUE_BUCKETS);
    expect(store['session:s0']).toBeUndefined();
    expect(store['session:s1']).toBeUndefined();
    expect(ids(store, 's2')).toEqual(['q2']);
    expect(ids(store, `s${MAX_QUEUE_BUCKETS + 1}`)).toHaveLength(1);
  });

  it('save validates the store and storage failures stay non-fatal', () => {
    const storage = memoryStorage();
    const dirty: QueueStore = {
      new: [
        item('a', 'a'),
        { id: 'a', text: 'dup', createdAt: 0 },
        { id: '', text: 'bad', createdAt: 0 },
      ],
      bogus: [item('b', 'b')],
    };
    expect(saveQueueStore(dirty, storage)).toBe(true);
    expect(loadQueueStore(storage)).toEqual({ new: [item('a', 'a')] });

    const throwing: FollowUpStorage = {
      getItem: () => {
        throw new Error('denied');
      },
      setItem: () => {
        throw new Error('quota');
      },
    };
    expect(loadQueueStore(throwing)).toEqual({});
    expect(saveQueueStore(dirty, throwing)).toBe(false);
    expect(loadQueueStore(null)).toEqual({});
    expect(saveQueueStore(dirty, null)).toBe(false);
  });
});

describe('new-thread migration', () => {
  it('moves `new` follow-ups onto the created session in order', () => {
    const store: QueueStore = {
      new: [item('n1', 'first follow-up'), item('n2', 'second follow-up')],
      'session:s1': [item('existing', 'already there')],
      'session:s2': [item('other', 'other thread')],
    };
    const migrated = migrateNewThreadQueue(store, 's1');
    expect(migrated.moved).toBe(2);
    expect(migrated.store.new).toBeUndefined();
    expect(queueForSession(migrated.store, 's1')).toEqual([
      item('n1', 'first follow-up'),
      item('n2', 'second follow-up'),
      item('existing', 'already there'),
    ]);
    expect(ids(migrated.store, 's2')).toEqual(['other']);
    // The source store is untouched.
    expect(ids(store, null)).toEqual(['n1', 'n2']);
  });

  it('deduplicates ids and keeps at most MAX_QUEUE_ITEMS', () => {
    const source = Array.from({ length: 12 }, (_, index) => item(`n${index}`, `new ${index}`));
    const target = Array.from({ length: 12 }, (_, index) => item(`t${index}`, `old ${index}`));
    const store: QueueStore = { new: source, 'session:s1': target };
    const migrated = migrateNewThreadQueue(store, 's1');
    expect(queueForSession(migrated.store, 's1')).toHaveLength(MAX_QUEUE_ITEMS);
    expect(ids(migrated.store, 's1')[0]).toBe('n0');
    expect(ids(migrated.store, 's1')[11]).toBe('n11');
    const withDuplicate: QueueStore = {
      new: [item('same', 'from new'), item('n2', 'two')],
      'session:s1': [item('same', 'from session'), item('t2', 'three')],
    };
    const deduped = migrateNewThreadQueue(withDuplicate, 's1');
    expect(ids(deduped.store, 's1')).toEqual(['same', 'n2', 't2']);
    expect(queueForSession(deduped.store, 's1')[0]?.text).toBe('from new');
  });

  it('is a no-op without a new-thread queue or a real session id', () => {
    const store = storeWith('s1', item('q1', 'one'));
    expect(migrateNewThreadQueue(store, 's1')).toEqual({ store, moved: 0 });
    expect(migrateNewThreadQueue(store, 's1').store).toBe(store);
    const onlyNew = storeWith(null, item('n1', 'new'));
    expect(migrateNewThreadQueue(onlyNew, null)).toEqual({ store: onlyNew, moved: 0 });
    expect(migrateNewThreadQueue(onlyNew, '').store).toBe(onlyNew);
    expect(migrateNewThreadQueue({ new: [] }, 's1').store).toEqual({ new: [] });
  });
});

describe('preview + auto-drain decision', () => {
  it('collapses whitespace and caps previews without touching the full text', () => {
    expect(queuePreview('  first line\n\nsecond\tline  ')).toBe('first line second line');
    expect(queuePreview('short')).toBe('short');
    const long = 'word '.repeat(60);
    const preview = queuePreview(long, 40);
    expect(preview.length).toBeLessThanOrEqual(40);
    expect(preview.endsWith('…')).toBe(true);
    expect(preview).not.toContain('\n');
    expect(queuePreview('anything', 0)).toBe('');
  });

  it('stops at the preview boundary without splitting supplementary characters or counting trailing blanks', () => {
    expect(queuePreview('  one\r\n\t two   ', 7)).toBe('one two');
    expect(queuePreview('  one\r\n\t two   more', 7)).toBe('one tw…');
    expect(queuePreview('ab🌄cd', 4)).toBe('ab…');
    expect(queuePreview('ab🌄cd', 5)).toBe('ab🌄…');
    expect(queuePreview('🌄', 1)).toBe('…');
    expect(queuePreview('x'.repeat(MAX_QUEUE_PROMPT_LENGTH))).toBe('x'.repeat(179) + '…');
    expect(queuePreview('a' + ' '.repeat(49_000), 1)).toBe('a');
  });

  it('auto-drains after completed, error and max_steps turns when idle and active', () => {
    expect([...AUTO_DRAIN_STOP_REASONS]).toEqual(['completed', 'error', 'max_steps']);
    for (const reason of ['completed', 'error', 'max_steps']) {
      expect(shouldAutoDrainFollowUp(autoInput({ reason }))).toBe(true);
    }
  });

  it('never auto-drains after a cancelled turn, an explicit Stop or unknown reason', () => {
    expect(shouldAutoDrainFollowUp(autoInput({ reason: 'cancelled' }))).toBe(false);
    expect(shouldAutoDrainFollowUp(autoInput({ reason: 'budget' }))).toBe(false);
    expect(shouldAutoDrainFollowUp(autoInput({ reason: '' }))).toBe(false);
    for (const reason of ['completed', 'error', 'max_steps']) {
      expect(shouldAutoDrainFollowUp(autoInput({ reason, manualStop: true }))).toBe(false);
    }
  });

  it('waits for the active session, a waiting prompt and a settled workspace', () => {
    expect(shouldAutoDrainFollowUp(autoInput({ queueCount: 0 }))).toBe(false);
    expect(shouldAutoDrainFollowUp(autoInput({ sessionActive: false }))).toBe(false);
    expect(shouldAutoDrainFollowUp(autoInput({ busy: true }))).toBe(false);
    expect(shouldAutoDrainFollowUp(autoInput({ cancelling: true }))).toBe(false);
    expect(shouldAutoDrainFollowUp(autoInput({ resyncing: true }))).toBe(false);
    expect(shouldAutoDrainFollowUp(autoInput({ permissionPending: true }))).toBe(false);
    // Error/max-steps still require the same settled conditions.
    expect(shouldAutoDrainFollowUp(autoInput({ reason: 'error', busy: true }))).toBe(false);
    expect(shouldAutoDrainFollowUp(autoInput({ reason: 'max_steps', sessionActive: false }))).toBe(
      false,
    );
  });
});

describe('composer Enter / Alt+Enter semantics (T23 + T55)', () => {
  it('sends on Enter while idle, steers on Enter while busy by default', () => {
    expect(resolveComposerSubmitAction(submitInput())).toBe('send');
    // T55: Follow-up behavior defaults to Steer (OpenCode default), including
    // when the field is omitted by older callers.
    expect(resolveComposerSubmitAction(submitInput({ busy: true }))).toBe('steer');
    expect(resolveComposerSubmitAction(submitInput({ busy: true, followUpBehavior: 'steer' }))).toBe(
      'steer',
    );
    expect(resolveComposerSubmitAction(submitInput({ busy: true, followUpBehavior: 'queue' }))).toBe(
      'queue',
    );
  });

  it('Alt+Enter always does the other one: queues under Steer, steers under Queue', () => {
    // Idle Alt+Enter is still queue-first (the caller drains immediately).
    expect(resolveComposerSubmitAction(submitInput({ altKey: true }))).toBe('queue');
    expect(resolveComposerSubmitAction(submitInput({ altKey: true, followUpBehavior: 'queue' }))).toBe(
      'queue',
    );
    // Busy: the alternate chord swaps with the preference.
    expect(resolveComposerSubmitAction(submitInput({ altKey: true, busy: true }))).toBe('queue');
    expect(
      resolveComposerSubmitAction(
        submitInput({ altKey: true, busy: true, followUpBehavior: 'steer' }),
      ),
    ).toBe('queue');
    expect(
      resolveComposerSubmitAction(
        submitInput({ altKey: true, busy: true, followUpBehavior: 'queue' }),
      ),
    ).toBe('steer');
    // Cmd/Ctrl+Enter follows the same pref rule while busy and still sends when idle.
    expect(resolveComposerSubmitAction(submitInput({ metaOrCtrl: true, busy: true }))).toBe('steer');
    expect(
      resolveComposerSubmitAction(
        submitInput({ metaOrCtrl: true, busy: true, followUpBehavior: 'queue' }),
      ),
    ).toBe('queue');
    expect(resolveComposerSubmitAction(submitInput({ metaOrCtrl: true }))).toBe('send');
    // Alt wins over Shift when combined (busy: alternate chord, not newline).
    expect(resolveComposerSubmitAction(submitInput({ altKey: true, shiftKey: true }))).toBe(
      'queue',
    );
    expect(
      resolveComposerSubmitAction(submitInput({ altKey: true, shiftKey: true, busy: true })),
    ).toBe('queue');
    expect(
      resolveComposerSubmitAction(
        submitInput({ altKey: true, shiftKey: true, busy: true, followUpBehavior: 'queue' }),
      ),
    ).toBe('steer');
  });

  it('keeps Shift+Enter as a newline, even while busy', () => {
    expect(resolveComposerSubmitAction(submitInput({ shiftKey: true }))).toBe('newline');
    expect(resolveComposerSubmitAction(submitInput({ shiftKey: true, busy: true }))).toBe(
      'newline',
    );
    // Shift+Cmd/Ctrl+Enter follows the existing send/steer/queue rule, not newline.
    expect(resolveComposerSubmitAction(submitInput({ shiftKey: true, metaOrCtrl: true }))).toBe(
      'send',
    );
    expect(
      resolveComposerSubmitAction(submitInput({ shiftKey: true, metaOrCtrl: true, busy: true })),
    ).toBe('steer');
    expect(
      resolveComposerSubmitAction(
        submitInput({ shiftKey: true, metaOrCtrl: true, busy: true, followUpBehavior: 'queue' }),
      ),
    ).toBe('queue');
  });

  it('ignores empty drafts, locked composers and non-Enter keys', () => {
    expect(resolveComposerSubmitAction(submitInput({ hasText: false }))).toBe('ignore');
    expect(resolveComposerSubmitAction(submitInput({ hasText: false, busy: true }))).toBe('ignore');
    expect(resolveComposerSubmitAction(submitInput({ hasText: false, altKey: true }))).toBe(
      'ignore',
    );
    expect(resolveComposerSubmitAction(submitInput({ locked: true }))).toBe('ignore');
    expect(resolveComposerSubmitAction(submitInput({ locked: true, busy: true }))).toBe('ignore');
    expect(resolveComposerSubmitAction(submitInput({ key: 'Tab' }))).toBe('ignore');
    expect(resolveComposerSubmitAction(submitInput({ key: 'a', altKey: true }))).toBe('ignore');
  });
});

describe('steer failure classification (T55)', () => {
  it('defers to the follow-up queue when the turn ended, is stopping, has no steps or the steer cap is full', () => {
    expect(classifySteerFailure('No turn is running.')).toBe('defer');
    expect(classifySteerFailure('The turn is already stopping.')).toBe('defer');
    expect(
      classifySteerFailure(
        'No steps remain in this turn; queue this prompt as a follow-up instead.',
      ),
    ).toBe('defer');
    expect(
      classifySteerFailure('Too many steers are already waiting for the next step (max 5).'),
    ).toBe('defer');
  });

  it('rejects prompt-level errors so the draft is kept', () => {
    expect(classifySteerFailure('Prompt cannot be empty.')).toBe('reject');
    expect(classifySteerFailure('Prompt is too long to steer.')).toBe('reject');
    expect(classifySteerFailure('the TruongCode runtime has been shut down')).toBe('reject');
    expect(classifySteerFailure('')).toBe('reject');
  });
});

describe('drafts and prompt-history interactions', () => {
  it('clearing the composer draft into the queue leaves history untouched', () => {
    const storage = memoryStorage();
    const draftKey = draftStorageKey('s1');
    let drafts = setDraftEntry({}, draftKey, 'queued follow-up');
    saveDrafts(drafts, storage);
    let history = recordPrompt([], 'already sent');
    savePromptHistory(history, storage);
    let store: QueueStore = {};
    const queued = enqueuePrompt(store, 's1', draftForSessionId(drafts, 's1'), {
      id: 'q1',
      now: 1,
    });
    expect(queued.ok).toBe(true);
    if (!queued.ok) return;
    store = queued.store;
    // The draft is cleared from the drafts store, but the queued text is kept
    // in the queue store; prompt history only records actual sends.
    drafts = clearDraftEntry(drafts, draftKey);
    saveDrafts(drafts, storage);
    expect(draftStorageKey('s1')).not.toBe(FOLLOWUPS_STORAGE_KEY);
    expect(draftForSessionId(drafts, 's1')).toBe('');
    expect(queueForSession(store, 's1')[0]?.text).toBe('queued follow-up');
    expect(history).toEqual(['already sent']);
    expect(loadPromptHistory(storage)).toEqual(['already sent']);

    // When the queued prompt is actually sent, it is removed from the queue
    // and only then recorded in prompt history.
    const sentText = queueForSession(store, 's1')[0]?.text ?? '';
    store = removeQueuedPrompt(store, 's1', 'q1');
    history = recordPrompt(history, sentText);
    savePromptHistory(history, storage);
    expect(queueForSession(store, 's1')).toEqual([]);
    expect(history).toEqual(['queued follow-up', 'already sent']);
    expect(loadPromptHistory(storage)).toEqual(['queued follow-up', 'already sent']);
  });

  it('keeps each store on its own versioned key and restores a removed prompt to the draft', () => {
    expect(new Set([DRAFTS_STORAGE_KEY, PROMPT_HISTORY_STORAGE_KEY, FOLLOWUPS_STORAGE_KEY]).size).toBe(
      3,
    );
    const storage = memoryStorage();
    let store = storeWith('s1', item('q1', 'editable prompt'));
    // Removing an item never silently rewrites the (empty) composer draft or
    // history; callers can put the text back into the draft explicitly.
    store = removeQueuedPrompt(store, 's1', 'q1');
    let drafts = setDraftEntry({}, draftStorageKey('s1'), 'editable prompt');
    saveDrafts(drafts, storage);
    expect(draftForSessionId(drafts, 's1')).toBe('editable prompt');
    expect(store).toEqual({});
    // A draft and a queued prompt for the same session coexist independently.
    const enqueued = enqueuePrompt(store, 's1', 'second prompt', { id: 'q2', now: 5 });
    expect(enqueued.ok).toBe(true);
    if (!enqueued.ok) return;
    store = enqueued.store;
    drafts = setDraftEntry(drafts, draftStorageKey('s1'), 'a different draft');
    saveDrafts(drafts, storage);
    expect(queueForSession(store, 's1')[0]?.text).toBe('second prompt');
    expect(draftForSessionId(drafts, 's1')).toBe('a different draft');
    expect(loadQueueStore(storage)).toEqual({});
    saveQueueStore(store, storage);
    expect(loadDrafts(storage)).toEqual(drafts);
    expect(loadQueueStore(storage)).toEqual(store);
  });
});

describe('queued custom-command overrides (T91)', () => {
  it('stores per-invocation overrides with the item and re-sends them after reload/edit', () => {
    const overrides = {
      agent: 'coach',
      model: 'muse-ember-1.1',
      subtask: true,
      title: 'Coach review',
    };
    const enqueued = enqueuePrompt({}, 's1', 'expanded command prompt', {
      id: 'q1',
      now: 1,
      overrides,
    });
    expect(enqueued.ok).toBe(true);
    if (!enqueued.ok) return;
    expect(enqueued.item.overrides).toEqual(overrides);
    // Persisted stores keep the overrides across a JSON round-trip.
    const storage = memoryStorage();
    expect(saveQueueStore(enqueued.store, storage)).toBe(true);
    const reloaded = loadQueueStore(storage);
    expect(queueForSession(reloaded, 's1')[0]?.overrides).toEqual(overrides);
    // Editing the queued text keeps the overrides; moving/restoring too.
    const edited = updateQueuedPrompt(reloaded, 's1', 'q1', 'edited prompt');
    expect(edited.ok).toBe(true);
    expect(queueForSession(edited.store, 's1')[0]?.overrides).toEqual(overrides);
    const restored = restoreQueuedPrompt({}, 's1', queueForSession(edited.store, 's1')[0] as QueuedPrompt);
    expect(queueForSession(restored, 's1')[0]?.overrides).toEqual(overrides);
  });

  it('ordinary prompts carry no overrides; corrupt persisted overrides are dropped, not applied', () => {
    const plain = enqueuePrompt({}, 's1', 'plain prompt', { id: 'q1', now: 1 });
    expect(plain.ok).toBe(true);
    if (!plain.ok) return;
    expect(plain.item.overrides).toBeUndefined();
    expect(Object.keys(plain.item).sort()).toEqual(['createdAt', 'id', 'text']);

    const parsed = parseQueueStore({
      version: 1,
      queues: {
        'session:s1': [
          { id: 'ok', text: 'coach', createdAt: 1, overrides: { agent: 'coach', model: null, subtask: false } },
          { id: 'sub', text: 'subtask', createdAt: 2, overrides: { agent: 'helper', model: null, subtask: true, title: 'Child' } },
          { id: 'bad', text: 'bad agent', createdAt: 3, overrides: { agent: 'Not A Slug', subtask: true } },
          { id: 'badmodel', text: 'bad model', createdAt: 4, overrides: { model: 'two words', subtask: true } },
          { id: 'junk', text: 'junk', createdAt: 5, overrides: 'coach' },
        ],
      },
    });
    const items = queueForSession(parsed, 's1');
    expect(items.map((entry) => entry.id)).toEqual(['ok', 'sub', 'bad', 'badmodel', 'junk']);
    expect(items[0]?.overrides).toEqual({ agent: 'coach', model: null, subtask: false });
    expect(items[1]?.overrides).toEqual({
      agent: 'helper',
      model: null,
      subtask: true,
      title: 'Child',
    });
    // Invalid override shapes are dropped (the prompt still queues as a plain
    // prompt, never with partial/unsafe routing).
    expect(items[2]?.overrides).toBeUndefined();
    expect(items[3]?.overrides).toBeUndefined();
    expect(items[4]?.overrides).toBeUndefined();
  });
});

describe('queued destination ownership', () => {
  const owner = { kind: 'chat' as const, workspace: 'C:\\work\\工具', sessionId: 'a', createdAt: 37 };
  const draft = { kind: 'draft' as const, workspace: owner.workspace };
  const row = session({ id: 'a', created_at: owner.createdAt });
  const active = { activeSessionId: 'a', activeSession: row, sessions: [row], workspacePath: owner.workspace };

  it('preserves the exact target through edits, retries, reordering and both store boundaries', () => {
    const initial = enqueuePrompt({}, 'a', 'First', {
      target: owner, id: 'a1', now: 99, overrides: { subtask: true, agent: null, model: null }, inPlace: true,
    });
    expect(initial.ok).toBe(true);
    const plus = enqueuePrompt(initial.store, 'a', 'Second', { target: owner, id: 'a2' });
    const edited = updateQueuedPrompt(plus.store, 'a', 'a1', 'Edited');
    const moved = moveQueuedPrompt(edited.store, 'a', 'a1', 'down');
    const failed = queueForSession(moved, 'a')[1];
    const restored = restoreQueuedPrompt(removeQueuedPrompt(moved, 'a', 'a1'), 'a', failed);
    const storage = memoryStorage();
    saveQueueStore(restored, storage);
    expect(queueForSession(loadQueueStore(storage), 'a')[0]).toEqual({
      id: 'a1', createdAt: 99, text: 'Edited', target: owner, overrides: { subtask: true, agent: null, model: null },
    });
    expect(queueForSession(loadQueueStore(storage), 'a')[1].target).toEqual(owner);
  });

  it('keeps malformed, mismatched and older items readable but never auto-authorized', () => {
    const targets = [
      undefined, null, {}, draft, { ...owner, sessionId: 'b' }, { ...owner, createdAt: -1 },
      { ...owner, workspace: '' }, { ...owner, workspace: 'x'.repeat(32_769) },
      { ...owner, workspace: 'C:\\bad\0name' }, { ...owner, createdAt: '37' }, { ...owner, extra: true },
      { ...owner, createdAt: Number.MAX_SAFE_INTEGER + 1 }, { ...owner, createdAt: 4.5 },
    ];
    const stored = parseQueueStore({ version: 1, queues: {
      'session:a': targets.map((target, i) => ({ ...item('q' + i, 'Kept'), target })),
      new: [{ ...item('d', 'Legacy draft'), target: owner }],
    } });
    expect(queueForSession(stored, 'a')).toHaveLength(targets.length);
    for (const message of [...stored.new, ...queueForSession(stored, 'a')]) {
      expect(message.target).toBeUndefined();
      expect(hiddenQueueTarget(message, 'a', active)).toBeUndefined();
    }
    expect(sameQueueTarget(undefined, undefined)).toBe(false);
    expect(queueTarget('/p', 'a')).toBeUndefined();
  });

  it('binds a confirmed first receipt only to fresh draft items of the same project', () => {
    const old = item('old', 'Legacy first');
    const store = enqueuePrompt({ new: [old] }, null, 'Fresh', { target: draft, id: 'fresh' }).store;
    const existing = enqueuePrompt(store, 'a', 'Previous', { id: 'earlier' }).store;
    const stored = parseQueueStore({ version: 1, queues: existing });
    expect(stored.new[1].target).toEqual(draft);
    for (const [receipt, expected] of [
      [owner, owner], [undefined, undefined], [{ ...owner, sessionId: 'b' }, undefined],
      [{ ...owner, workspace: 'another' }, undefined], [{ ...owner, createdAt: 1.5 }, undefined],
    ] as const) {
      const migrated = migrateNewThreadQueue(stored, 'a', receipt);
      expect(migrated.moved).toBe(2);
      const queue = queueForSession(migrated.store, 'a');
      expect(queue.map((entry) => entry.id)).toEqual(['old', 'fresh', 'earlier']);
      expect(queue.map((entry) => entry.target)).toEqual([undefined, expected, undefined]);
    }
    expect(stored.new[1].target).toEqual(draft);
  });

  it('uses the displayed row and rejects contradictory local or hidden state', () => {
    const message = { ...item('q', 'Follow'), target: owner };
    const elsewhere = { activeSessionId: null, activeSession: null, sessions: [], workspacePath: '/other' };
    expect(displayedQueueTarget(active)).toEqual(owner);
    expect(displayedQueueTarget({ ...active, activeSession: null })).toBeUndefined();
    expect(displayedQueueTarget({ ...active, activeSessionId: null })).toBeUndefined();
    expect(displayedQueueTarget({ ...active, activeSession: { ...row, parent_id: 'p' } })).toBeUndefined();
    expect(sameQueueTarget(owner, { ...owner, createdAt: 38 })).toBe(false);
    expect(hiddenQueueTarget(message, 'b', active)).toBeUndefined();
    expect(hiddenQueueTarget(message, 'a', elsewhere, active)).toEqual(owner);
    expect(hiddenQueueTarget(message, 'a', elsewhere)).toEqual(owner);
    expect(hiddenQueueTarget(message, 'a', { ...elsewhere, sessions: [row] })).toBeUndefined();
    const replaced = { ...row, created_at: 38 };
    expect(displayedQueueTarget({ ...active, sessions: [replaced] })).toBeUndefined();
    expect(hiddenQueueTarget(message, 'a', elsewhere, { ...active, activeSession: replaced })).toBeUndefined();
    expect(hiddenQueueTarget(message, 'a', active, { ...active, sessions: [replaced] })).toBeUndefined();
  });
});
