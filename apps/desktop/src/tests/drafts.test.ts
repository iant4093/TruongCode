// Composer drafts + prompt history (T18): per-session keys, defensive
// localStorage persistence, size caps, boundary-aware history recall helpers.
import { describe, expect, it } from 'vitest';
import {
  DRAFTS_STORAGE_KEY,
  MAX_DRAFT_ENTRIES,
  MAX_DRAFT_LENGTH,
  MAX_HISTORY_PROMPT_LENGTH,
  MAX_PROMPT_HISTORY,
  NEW_THREAD_DRAFT_KEY,
  PROMPT_HISTORY_STORAGE_KEY,
  caretOnFirstLine,
  caretOnLastLine,
  clearDraftEntry,
  draftForSessionId,
  draftStorageKey,
  historyStep,
  draftRecord,
  loadDraftState,
  rebindSavedDraft,
  loadDrafts,
  loadPromptHistory,
  parseDrafts,
  parsePromptHistory,
  recordPrompt,
  removeSavedDrafts,
  replaceSavedDraft,
  retireLegacyDraft,
  saveDrafts,
  saveNamedDraft,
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

describe('draft storage keys', () => {
  it('keys per session and keeps the new-thread bucket separate', () => {
    expect(draftStorageKey('abc')).toBe('session:abc');
    expect(draftStorageKey('  abc  ')).toBe('session:abc');
    expect(draftStorageKey(null)).toBe(NEW_THREAD_DRAFT_KEY);
    expect(draftStorageKey(undefined)).toBe(NEW_THREAD_DRAFT_KEY);
    expect(draftStorageKey('')).toBe(NEW_THREAD_DRAFT_KEY);
    expect(draftStorageKey('   ')).toBe(NEW_THREAD_DRAFT_KEY);
    expect(draftStorageKey('abc')).not.toBe(draftStorageKey('def'));
    expect(draftForSessionId({ new: 'new draft', 'session:a': 'a draft' }, null)).toBe('new draft');
    expect(draftForSessionId({ new: 'new draft', 'session:a': 'a draft' }, 'a')).toBe('a draft');
    expect(draftForSessionId({ new: 'new draft' }, 'a')).toBe('');
  });
});

describe('named draft writes across windows', () => {
  const owner = 'session:one';
  const peer = 'session:two';
  const local = { [owner]: 'Original', [peer]: 'Cached' };

  function changing(at: number, next: Record<string, string>) {
    const storage = memoryStorage();
    saveDrafts(local, storage);
    let reads = 0;
    let writes = 0;
    return {
      getItem(key: string) {
        if (++reads === at) saveDrafts(next, storage);
        return storage.getItem(key);
      },
      setItem(key: string, value: string) {
        writes++;
        storage.setItem(key, value);
      },
      writes: () => writes,
    };
  }

  it('rechecks before ordinary writes and permanent deletes, leaving unrelated and pending data intact', () => {
    const changed = { [owner]: 'Original', [peer]: 'Revised', new: 'Legacy' };
    const edit = changing(2, changed);
    expect(saveNamedDraft('one', 'Original', 'Typed', local, edit)).toBe(true);
    expect(loadDrafts(edit)).toEqual({ ...changed, [owner]: 'Typed' });
    expect(edit.writes()).toBe(1);
    const deletion = changing(2, changed);
    expect(removeSavedDrafts(new Set(['one', '', 'new']), deletion)).toBe(true);
    expect(loadDrafts(deletion)).toEqual({ [peer]: 'Revised', new: 'Legacy' });
    expect(deletion.writes()).toBe(1);
    const admission = changing(2, changed);
    expect(replaceSavedDraft('one', 'Original', 'Reviewed', admission)).toBeNull();
    expect(admission.writes()).toBe(0);
  });

  it('refuses changed or missing active entries, late readback mismatches and changed legacy text', () => {
    for (const at of [1, 2, 3]) for (const update of ['', 'Another editor']) {
      const changed: Record<string, string> = update ? { [owner]: update, [peer]: 'Edited' } : { [peer]: 'Edited' };
      const edit = changing(at, changed);
      expect(saveNamedDraft('one', 'Original', 'Typed', local, edit)).toBe(false);
      expect(loadDrafts(edit)).toEqual(changed);
      expect(edit.writes()).toBe(at === 3 ? 1 : 0);
    }
    const storage = memoryStorage();
    saveDrafts({ [owner]: 'Revised', new: 'Newer' }, storage);
    expect(retireLegacyDraft('Legacy', storage)).toBe(false);
    expect(loadDrafts(storage).new).toBe('Newer');
    expect(retireLegacyDraft('Newer', storage)).toBe(true);
    expect(loadDrafts(storage)).toEqual({ [owner]: 'Revised' });
  });

  it('prunes only an already known oldest chat and never the legacy bucket', () => {
    const full = Object.fromEntries(Array.from({ length: MAX_DRAFT_ENTRIES }, (_, i) => ['session:' + i, 'Saved ' + i]));
    const storage = memoryStorage();
    saveDrafts(full, storage);
    expect(saveNamedDraft('one', '', 'Typed', {}, storage)).toBe(false);
    expect(saveNamedDraft('one', '', 'Typed', { ...full, 'session:0': 'Old' }, storage)).toBe(false);
    expect(loadDrafts(storage)).toEqual(full);
    expect(saveNamedDraft('one', '', 'Typed', full, storage)).toBe(true);
    expect(loadDrafts(storage)).toEqual({ ...clearDraftEntry(full, 'session:0'), [owner]: 'Typed' });
    const legacy = { new: 'Pending', ...clearDraftEntry(full, 'session:0') };
    saveDrafts(legacy, storage);
    expect(saveNamedDraft('one', '', 'Typed', legacy, storage)).toBe(false);
    expect(loadDrafts(storage)).toEqual(legacy);
  });

  it('rejects invalid editors, private input, malformed stores and unavailable storage', () => {
    const storage = memoryStorage();
    for (const id of ['', ' one', 'one ']) expect(saveNamedDraft(id, '', 'Typed', {}, storage)).toBe(false);
    for (const text of ['/btw question', '/secret variable', '/connect', '/goal test', 'x'.repeat(MAX_DRAFT_LENGTH + 1)]) {
      expect(saveNamedDraft('one', '', text, {}, storage)).toBe(false);
    }
    expect(storage.data.size).toBe(0);
    for (const raw of ['{', '{}', '{"version":1,"drafts":{"new":123}}']) {
      storage.setItem(DRAFTS_STORAGE_KEY, raw);
      expect(saveNamedDraft('one', '', 'Typed', {}, storage)).toBe(false);
      expect(removeSavedDrafts(new Set(['two']), storage)).toBe(false);
      expect(storage.getItem(DRAFTS_STORAGE_KEY)).toBe(raw);
    }
    expect(saveNamedDraft('one', '', 'Typed', {}, null)).toBe(false);
    expect(saveNamedDraft('one', '', 'Typed', {}, { getItem: () => null, setItem: () => { throw new Error(); } })).toBe(false);
  });
});

describe('named draft ownership', () => {
  const chat = { kind: 'chat', sessionId: 'one', workspace: 'C:\\work\\demo', createdAt: 100 } as const;
  const key = draftStorageKey(chat.sessionId);
  const peer = draftStorageKey('other');
  const original = { [key]: 'Original', [peer]: 'Legacy', new: 'Pending' };
  const stamp = { workspace: chat.workspace, createdAt: chat.createdAt };

  it('binds only an explicit edit in the same envelope and keeps legacy reads and probes unchanged', () => {
    const storage = memoryStorage();
    saveDrafts(original, storage);
    const raw = storage.getItem(DRAFTS_STORAGE_KEY);
    expect(loadDraftState(storage).owners.size).toBe(0);
    expect(replaceSavedDraft('one', 'Original', 'Original', storage, chat)).toEqual(original);
    expect(storage.getItem(DRAFTS_STORAGE_KEY)).toBe(raw);
    expect(saveNamedDraft('one', 'Original', 'Edited', original, storage, chat)).toBe(true);
    const next = { [peer]: 'Legacy', new: 'Pending', [key]: 'Edited' };
    expect(JSON.parse(storage.getItem(DRAFTS_STORAGE_KEY)!)).toEqual({
      version: 1, drafts: next, owners: { [key]: stamp },
    });
    expect(loadDraftState(storage)).toEqual({ drafts: next, owners: new Map([['one', chat]]) });
    expect(saveDrafts({}, storage)).toBe(false);
    expect(retireLegacyDraft('Pending', storage)).toBe(true);
    expect(loadDraftState(storage).owners.get('one')).toEqual(chat);
    expect(replaceSavedDraft('one', 'Edited', '', storage, chat)).toEqual({ [peer]: 'Legacy' });
    expect(storage.getItem(DRAFTS_STORAGE_KEY)).toBe(JSON.stringify({ version: 1, drafts: { [peer]: 'Legacy' } }));
  });

  it.each([null, {}, { ...stamp, createdAt: 0 }, { ...stamp, createdAt: 1.1 },
    { ...stamp, createdAt: Number.MAX_SAFE_INTEGER + 1 }, { ...stamp, workspace: '' },
    { ...stamp, workspace: 'a\0b' }, { ...stamp, workspace: ' '.repeat(20) }, { ...stamp, extra: true }])(
    'never treats an invalid binding as ordinary legacy text (%j)', malformed => {
      const raw = JSON.stringify({ version: 1, drafts: original, owners: { [key]: malformed } });
      const storage = memoryStorage({ [DRAFTS_STORAGE_KEY]: raw });
      expect(loadDrafts(storage)).toEqual({ [peer]: 'Legacy', new: 'Pending' });
      expect(draftRecord(raw)).toBeNull();
      expect(saveNamedDraft('one', '', 'Replacement', {}, storage, chat)).toBe(false);
      expect(storage.getItem(DRAFTS_STORAGE_KEY)).toBe(raw);
    },
  );

  it('refuses equal-byte clears, overwrites and deletes from a different owner or stale editor', () => {
    const storage = memoryStorage();
    expect(saveNamedDraft('one', '', 'Text', {}, storage, chat)).toBe(true);
    const raw = storage.getItem(DRAFTS_STORAGE_KEY);
    const known = loadDraftState(storage);
    for (const other of [undefined, { ...chat, createdAt: 101 }, { ...chat, workspace: 'C:/work/demo' },
      { ...chat, sessionId: 'another' }]) {
      expect(replaceSavedDraft('one', 'Text', 'Text', storage, other)).toBeNull();
      expect(replaceSavedDraft('one', 'Text', '', storage, other)).toBeNull();
      expect(saveNamedDraft('one', 'Text', 'Revised', known.drafts, storage, other)).toBe(false);
      const owners = other ? new Map([['one', other]]) : new Map();
      expect(removeSavedDrafts(new Set(['one']), storage, { drafts: known.drafts, owners })).toBe(false);
    }
    expect(removeSavedDrafts(new Set(['one']), storage, { ...known, drafts: { [key]: 'Stale' } })).toBe(false);
    expect(storage.getItem(DRAFTS_STORAGE_KEY)).toBe(raw);
    expect(removeSavedDrafts(new Set(['one']), storage, known)).toBe(true);
    expect(loadDrafts(storage)).toEqual({});
  });

  it('requires the current oldest binding before pruning at capacity', () => {
    const storage = memoryStorage();
    expect(saveNamedDraft('one', '', 'Original', {}, storage, chat)).toBe(true);
    for (let i = 1; i < MAX_DRAFT_ENTRIES; i++) {
      expect(saveNamedDraft(String(i), '', 'Sibling', loadDrafts(storage), storage)).toBe(true);
    }
    const { drafts, owners } = loadDraftState(storage);
    expect(saveNamedDraft('newest', '', 'Typing', drafts, storage)).toBe(false);
    const stale = new Map([['one', { ...chat, createdAt: 80 }]]);
    expect(saveNamedDraft('newest', '', 'Typing', drafts, storage, undefined, stale)).toBe(false);
    expect(loadDraftState(storage)).toEqual({ drafts, owners });
    expect(saveNamedDraft('newest', '', 'Typing', drafts, storage, undefined, owners)).toBe(true);
    expect(loadDraftState(storage).owners.size).toBe(0);
    expect(Object.keys(loadDrafts(storage))).toHaveLength(MAX_DRAFT_ENTRIES);
  });

  it('moves only the exact reviewed draft and leaves other entries untouched', () => {
    const storage = memoryStorage();
    saveDrafts(original, storage);
    expect(saveNamedDraft('one', 'Original', 'Edited', original, storage, chat)).toBe(true);
    const target = { ...chat, workspace: '/new' };
    const previous = storage.getItem(DRAFTS_STORAGE_KEY);
    expect(rebindSavedDraft(chat, target, 'Original', storage)).toBe(false);
    expect(rebindSavedDraft(chat, { ...target, createdAt: 102 }, 'Edited', storage)).toBe(false);
    expect(rebindSavedDraft({ ...chat, workspace: 'stale' }, target, 'Edited', storage)).toBe(false);
    expect(storage.getItem(DRAFTS_STORAGE_KEY)).toBe(previous);
    expect(rebindSavedDraft(chat, target, 'Edited', storage)).toBe(true);
    expect(loadDraftState(storage)).toEqual({ drafts: { ...original, [key]: 'Edited' },
      owners: new Map([['one', target]]) });
    expect(rebindSavedDraft(chat, target, 'Edited', storage)).toBe(false);
  });
});

describe('draft map updates', () => {
  it('sets, replaces, clears and ignores invalid keys or oversized text', () => {
    let drafts = setDraftEntry({}, 'new', 'hello');
    expect(drafts).toEqual({ new: 'hello' });
    drafts = setDraftEntry(drafts, 'session:s1', 'first');
    drafts = setDraftEntry(drafts, 'session:s1', 'second');
    expect(drafts).toEqual({ new: 'hello', 'session:s1': 'second' });
    // Rewriting an existing key keeps it most recent for pruning.
    drafts = setDraftEntry(drafts, 'new', 'updated');
    expect(Object.keys(drafts)).toEqual(['session:s1', 'new']);
    expect(clearDraftEntry(drafts, 'session:s1')).toEqual({ new: 'updated' });
    expect(clearDraftEntry(drafts, 'missing')).toBe(drafts);
    expect(setDraftEntry(drafts, 'bogus', 'x')).toBe(drafts);
    expect(setDraftEntry(drafts, 'session:', 'x')).toBe(drafts);
    expect(setDraftEntry(drafts, 'new', '')).toEqual({ 'session:s1': 'second' });
    const huge = 'x'.repeat(MAX_DRAFT_LENGTH + 1);
    expect(setDraftEntry(drafts, 'new', huge)).toBe(drafts);
    // The boundary length is still persisted.
    expect(setDraftEntry(drafts, 'new', 'x'.repeat(MAX_DRAFT_LENGTH)).new).toHaveLength(
      MAX_DRAFT_LENGTH,
    );
    // Empty draft on an unknown key is a no-op.
    expect(setDraftEntry({}, 'new', '')).toEqual({});
  });

  it('caps the map at MAX_DRAFT_ENTRIES, pruning the oldest entries', () => {
    let drafts = {};
    for (let index = 0; index < MAX_DRAFT_ENTRIES + 3; index += 1) {
      drafts = setDraftEntry(drafts, `session:s${index}`, `draft ${index}`);
    }
    const keys = Object.keys(drafts);
    expect(keys).toHaveLength(MAX_DRAFT_ENTRIES);
    expect(keys[0]).toBe('session:s3');
    expect(keys[keys.length - 1]).toBe(`session:s${MAX_DRAFT_ENTRIES + 2}`);
  });
});

describe('draft persistence', () => {
  it('round-trips the versioned map under the versioned key', () => {
    const storage = memoryStorage();
    const drafts = { new: 'new thread', 'session:s1': 'follow-up' };
    expect(saveDrafts(drafts, storage)).toBe(true);
    expect(storage.data.has(DRAFTS_STORAGE_KEY)).toBe(true);
    expect(loadDrafts(storage)).toEqual(drafts);
    const parsed = JSON.parse(storage.data.get(DRAFTS_STORAGE_KEY) ?? '{}') as {
      version: number;
      drafts: Record<string, string>;
    };
    expect(parsed.version).toBe(1);
    expect(parsed.drafts).toEqual(drafts);
  });

  it('returns an empty map for missing/corrupt/wrong-version data and never throws', () => {
    expect(loadDrafts(memoryStorage())).toEqual({});
    expect(loadDrafts(memoryStorage({ [DRAFTS_STORAGE_KEY]: '{not json' }))).toEqual({});
    expect(loadDrafts(memoryStorage({ [DRAFTS_STORAGE_KEY]: 'null' }))).toEqual({});
    expect(parseDrafts({ version: 2, drafts: { new: 'x' } })).toEqual({});
    expect(parseDrafts({ drafts: { new: 'x' } })).toEqual({});
    expect(parseDrafts({ version: 1, drafts: [] })).toEqual({});
    const broken: ComposerStorage = {
      getItem: () => {
        throw new Error('denied');
      },
      setItem: () => {
        throw new Error('quota');
      },
    };
    expect(loadDrafts(broken)).toEqual({});
    expect(saveDrafts({ new: 'x' }, broken)).toBe(false);
  });

  it('drops malformed, empty, oversized and unknown-key entries on load', () => {
    const parsed = parseDrafts({
      version: 1,
      drafts: {
        new: 'kept',
        'session:a': 'also kept',
        'session:   ': 'blank id',
        unknown: 'nope',
        empty: '',
        'session:big': 'x'.repeat(MAX_DRAFT_LENGTH + 1),
        'session:num': 42,
      },
    });
    expect(parsed).toEqual({ new: 'kept', 'session:a': 'also kept' });
  });
});

describe('prompt history', () => {
  it('records trimmed prompts newest-first with consecutive dedupe only', () => {
    expect(recordPrompt([], '  hello  ')).toEqual(['hello']);
    expect(recordPrompt(['hello'], 'hello')).toEqual(['hello']);
    expect(recordPrompt(['hello'], '  hello  ')).toEqual(['hello']);
    expect(recordPrompt(['hello'], 'next')).toEqual(['next', 'hello']);
    expect(recordPrompt(['b', 'a'], 'a')).toEqual(['a', 'b', 'a']);
    expect(recordPrompt(['a'], '   ')).toEqual(['a']);
    expect(recordPrompt([], '')).toEqual([]);
    expect(recordPrompt(['a'], 'x'.repeat(MAX_HISTORY_PROMPT_LENGTH + 1))).toEqual(['a']);
  });

  it('caps history at MAX_PROMPT_HISTORY newest entries', () => {
    let history: string[] = [];
    for (let index = 0; index < MAX_PROMPT_HISTORY + 5; index += 1) {
      history = recordPrompt(history, `prompt ${index}`);
    }
    expect(history).toHaveLength(MAX_PROMPT_HISTORY);
    expect(history[0]).toBe(`prompt ${MAX_PROMPT_HISTORY + 4}`);
    expect(history[history.length - 1]).toBe('prompt 5');
  });

  it('round-trips history under the versioned key and tolerates corrupt data', () => {
    const storage = memoryStorage();
    const prompts = ['second', 'first'];
    expect(savePromptHistory(prompts, storage)).toBe(true);
    expect(storage.data.has(PROMPT_HISTORY_STORAGE_KEY)).toBe(true);
    expect(loadPromptHistory(storage)).toEqual(prompts);
    expect(loadPromptHistory(memoryStorage())).toEqual([]);
    expect(loadPromptHistory(memoryStorage({ [PROMPT_HISTORY_STORAGE_KEY]: 'nope' }))).toEqual([]);
    expect(parsePromptHistory({ version: 1, prompts: [' a ', 'a', '', 42, 'b'] })).toEqual([
      'a',
      'b',
    ]);
    expect(parsePromptHistory({ version: 0, prompts: ['a'] })).toEqual([]);
    const broken: ComposerStorage = {
      getItem: () => {
        throw new Error('denied');
      },
      setItem: () => {
        throw new Error('quota');
      },
    };
    expect(loadPromptHistory(broken)).toEqual([]);
    expect(savePromptHistory(['a'], broken)).toBe(false);
  });
});

describe('history recall boundaries', () => {
  it('only recalls older on the first line (including the empty composer)', () => {
    expect(caretOnFirstLine('', 0)).toBe(true);
    expect(caretOnFirstLine('hello', 0)).toBe(true);
    expect(caretOnFirstLine('hello', 2)).toBe(true);
    expect(caretOnFirstLine('hello', 5)).toBe(true);
    expect(caretOnFirstLine('line one\nline two', 0)).toBe(true);
    expect(caretOnFirstLine('line one\nline two', 8)).toBe(true);
    expect(caretOnFirstLine('line one\nline two', 9)).toBe(false);
    expect(caretOnFirstLine('line one\nline two', 17)).toBe(false);
    // Out-of-range carets clamp to the text.
    expect(caretOnFirstLine('a\nb', 99)).toBe(false);
    expect(caretOnFirstLine('a\nb', -3)).toBe(true);
  });

  it('only moves forward on the last line', () => {
    expect(caretOnLastLine('', 0)).toBe(true);
    expect(caretOnLastLine('hello', 0)).toBe(true);
    expect(caretOnLastLine('hello', 5)).toBe(true);
    expect(caretOnLastLine('line one\nline two', 0)).toBe(false);
    expect(caretOnLastLine('line one\nline two', 8)).toBe(false);
    expect(caretOnLastLine('line one\nline two', 9)).toBe(true);
    expect(caretOnLastLine('line one\nline two', 17)).toBe(true);
    expect(caretOnLastLine('a\nb', 99)).toBe(true);
  });

  it('steps older through history, clamps at the oldest and newer back to the draft', () => {
    // Entering history from the in-progress draft.
    expect(historyStep(null, 3, 'older')).toBe(0);
    expect(historyStep(0, 3, 'older')).toBe(1);
    expect(historyStep(1, 3, 'older')).toBe(2);
    expect(historyStep(2, 3, 'older')).toBe(2);
    // Moving forward, then back to the in-progress draft (null).
    expect(historyStep(2, 3, 'newer')).toBe(1);
    expect(historyStep(1, 3, 'newer')).toBe(0);
    expect(historyStep(0, 3, 'newer')).toBeNull();
    expect(historyStep(null, 3, 'newer')).toBeNull();
    // Empty history never navigates.
    expect(historyStep(null, 0, 'older')).toBeNull();
    expect(historyStep(0, 0, 'newer')).toBeNull();
    // Out-of-range cursors clamp.
    expect(historyStep(99, 3, 'older')).toBe(2);
    expect(historyStep(99, 3, 'newer')).toBe(1);
  });
});
