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
  loadDrafts,
  loadPromptHistory,
  parseDrafts,
  parsePromptHistory,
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
