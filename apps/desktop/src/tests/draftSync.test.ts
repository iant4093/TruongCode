import { describe, expect, it, vi } from 'vitest';
import { DRAFT_REVISION, newDraftRevision } from '../lib/draftRevision';
import {
  DRAFTS_STORAGE_KEY, draftRecord, loadDrafts, removeSavedDrafts, replaceSavedDraft,
  rebindSavedDraft, retireLegacyDraft, saveDrafts, saveNamedDraft,
} from '../lib/drafts';
import { writeNamedDraft, type DraftStorage } from '../lib/draftSync';
import type { withReviewRevision } from '../lib/reviewCommentRevision';

const id = 'original-chat';
const key = 'session:' + id;

function fixture(setup?: (attempt: number) => 'abort' | 'blocked' | void) {
  const data = new Map<string, string>();
  const storage: DraftStorage = {
    getItem: key => data.get(key) ?? null,
    setItem: (key, value) => { data.set(key, value); },
    removeItem: key => { data.delete(key); },
  };
  const state = { revision: undefined as string | undefined, attempts: 0, committed: [] as string[] };
  const transaction: typeof withReviewRevision = async (signal, visit, scope) => {
    expect(scope).toBe('draft');
    state.attempts++;
    const mode = setup?.(state.attempts);
    if (mode === 'blocked' || signal.aborted) throw Error('unavailable');
    let update: string | undefined;
    visit({ observed: state.revision, advance: revision => { update = revision; } });
    if (mode === 'abort') throw Error('aborted after publication');
    if (update) {
      state.revision = update;
      state.committed.push(update);
    }
  };
  return { storage, transaction, state, data };
}

function store(driver: DraftStorage) {
  return saveNamedDraft(id, '', 'Initial text', {}, driver);
}

describe('a shared named draft revision', () => {
  it('accepts canonical legacy data and read-only checks without migrating or writing', async () => {
    const driver = fixture();
    const original = { new: 'Waiting', [key]: 'Original' };
    expect(saveDrafts(original, driver.storage)).toBe(true);
    const before = driver.storage.getItem(DRAFTS_STORAGE_KEY);
    expect(draftRecord(before)?.drafts).toEqual(original);
    expect(await writeNamedDraft(s => replaceSavedDraft(id, 'Original', 'Original', s), driver))
      .toEqual({ ok: true, value: original });
    expect(driver.storage.getItem(DRAFTS_STORAGE_KEY)).toBe(before);
    expect(driver.state.committed).toEqual([]);
    expect(await writeNamedDraft(s => retireLegacyDraft('Waiting', s), driver)).toEqual({ ok: true, value: true });
    expect(loadDrafts(driver.storage)).toEqual({ [key]: 'Original' });
    expect(driver.state.committed).toHaveLength(1);
    expect(driver.state.revision).toMatch(DRAFT_REVISION);
    expect(draftRecord(driver.storage.getItem(DRAFTS_STORAGE_KEY))?.revision).toBe(driver.state.revision);
    expect(replaceSavedDraft(id, 'Original', 'Original', driver.storage)).toEqual({ [key]: 'Original' });
    expect(replaceSavedDraft(id, 'Original', '', driver.storage)).toBeNull();
    expect(saveDrafts({}, driver.storage)).toBe(false);
    expect(removeSavedDrafts(new Set([id]), driver.storage)).toBe(false);
    expect(loadDrafts(driver.storage)).toEqual({ [key]: 'Original' });
  });

  it('keeps a multi-write move and rollback in one receipt and expires the writer on return', async () => {
    const driver = fixture();
    let captured!: DraftStorage;
    const result = await writeNamedDraft(s => {
      captured = s;
      return store(s) && !!replaceSavedDraft(id, 'Initial text', 'Moved', s) &&
        !!replaceSavedDraft(id, 'Moved', 'Initial text', s) &&
        !!replaceSavedDraft(id, 'Initial text', 'Initial text', s);
    }, driver);
    expect(result).toEqual({ ok: true, value: true });
    expect(driver.state.committed).toEqual([expect.stringMatching(DRAFT_REVISION)]);
    expect(loadDrafts(driver.storage)).toEqual({ [key]: 'Initial text' });
    expect(removeSavedDrafts(new Set([id]), captured)).toBe(false);
    expect(captured.draftReceipt?.matches(driver.storage.getItem(DRAFTS_STORAGE_KEY))).toBe(false);
    expect(await writeNamedDraft(s => removeSavedDrafts(new Set([id]), s), driver)).toEqual({ ok: true, value: true });
    expect(driver.state.committed).toHaveLength(2);
    expect(loadDrafts(driver.storage)).toEqual({});
    expect([...driver.data.keys()]).toEqual([DRAFTS_STORAGE_KEY]);
  });

  it('retries a lagging renderer once before entering the action, never after it', async () => {
    const driver = fixture();
    expect((await writeNamedDraft(store, driver)).ok).toBe(true);
    const original = driver.storage.getItem;
    driver.storage.getItem = vi.fn(original).mockReturnValueOnce(null);
    const action = vi.fn((s: DraftStorage) => replaceSavedDraft(id, 'Initial text', 'After', s));
    expect(await writeNamedDraft(action, driver)).toEqual({ ok: true, value: { [key]: 'After' } });
    expect(action).toHaveBeenCalledTimes(1);
    expect(driver.state.attempts).toBe(3);
    driver.state.revision = newDraftRevision();
    expect(await writeNamedDraft(action, driver)).toEqual({ ok: false, reason: 'revision' });
    expect(action).toHaveBeenCalledTimes(1);
    expect(driver.state.attempts).toBe(5);
    expect(loadDrafts(driver.storage)).toEqual({ [key]: 'After' });
  });

  it('finishes only the metadata after a transaction abort, including when the prior revision exists', async () => {
    const driver = fixture(n => n === 1 || n === 3 ? 'abort' : undefined);
    const action = vi.fn(store);
    const writes = vi.spyOn(driver.storage, 'setItem');
    expect(await writeNamedDraft(action, driver)).toEqual({ ok: true, value: true });
    expect(action).toHaveBeenCalledTimes(1);
    expect(writes).toHaveBeenCalledTimes(1);
    expect(await writeNamedDraft(s => replaceSavedDraft(id, 'Initial text', 'Edited', s), driver))
      .toEqual({ ok: true, value: { [key]: 'Edited' } });
    expect(writes).toHaveBeenCalledTimes(2);
    expect(driver.state.attempts).toBe(4);
    expect(driver.state.committed).toEqual([expect.stringMatching(DRAFT_REVISION), expect.stringMatching(DRAFT_REVISION)]);
    expect(driver.state.committed[0]).not.toBe(driver.state.committed[1]);
    expect(driver.state.revision).toBe(draftRecord(driver.storage.getItem(DRAFTS_STORAGE_KEY))?.revision);
  });

  it.each(['wire', 'revision', 'second abort'])('does not repair through a changed %s', async change => {
    const driver = fixture(n => {
      if (n === 1 || change === 'second abort') return 'abort';
      if (change === 'wire') driver.storage.removeItem(DRAFTS_STORAGE_KEY);
      else driver.state.revision = newDraftRevision();
    });
    const action = vi.fn(store);
    expect(await writeNamedDraft(action, driver)).toEqual({ ok: false, reason: 'revision' });
    expect(driver.state.attempts).toBe(2);
    expect(driver.state.committed).toEqual([]);
    expect(loadDrafts(driver.storage)).toEqual(change === 'wire' ? {} : { [key]: 'Initial text' });
    expect(action).toHaveBeenCalledTimes(1);
  });

  it('refuses malformed or unavailable state, cancelled intents and private input without any revision writes', async () => {
    const driver = fixture();
    const action = vi.fn(store);
    const cancelled = new AbortController();
    cancelled.abort();
    expect(await writeNamedDraft(action, { ...driver, signal: cancelled.signal })).toMatchObject({ reason: 'cancelled' });
    expect(await writeNamedDraft(action, fixture(() => 'blocked'))).toMatchObject({ reason: 'unavailable' });
    expect(await writeNamedDraft(action, { storage: null })).toMatchObject({ reason: 'unavailable' });
    for (const raw of ['{', '{"version":1,"drafts":{},"revision":"invalid"}', '{"drafts":{},"version":1}']) {
      driver.storage.setItem(DRAFTS_STORAGE_KEY, raw);
      expect(await writeNamedDraft(action, driver)).toMatchObject({ ok: false });
      expect(saveDrafts({}, driver.storage)).toBe(false);
      expect(driver.storage.getItem(DRAFTS_STORAGE_KEY)).toBe(raw);
    }
    driver.storage.removeItem(DRAFTS_STORAGE_KEY);
    expect(action).not.toHaveBeenCalled();
    expect(await writeNamedDraft(s => saveNamedDraft(id, '', '/side private', {}, s), driver))
      .toEqual({ ok: true, value: false });
    driver.storage.setItem = () => { throw new Error('quota'); };
    expect(await writeNamedDraft(action, driver)).toEqual({ ok: true, value: false });
    expect(driver.state.committed).toEqual([]);
    expect(driver.data.size).toBe(0);
  });
});

it('keeps the owner when another page edits back to the original bytes under a newer revision', async () => {
  const driver = fixture();
  const owner = { kind: 'chat', sessionId: id, workspace: '/old', createdAt: 7 } as const;
  const other = { ...owner, workspace: '/new' };
  const edit = (from: string, to: string) =>
    writeNamedDraft(s => saveNamedDraft(id, from, to, { [key]: from }, s, owner), driver);
  expect(await edit('', 'A')).toEqual({ ok: true, value: true });
  expect(await edit('A', 'B')).toEqual({ ok: true, value: true });
  expect(await edit('B', 'A')).toEqual({ ok: true, value: true });
  const stored = driver.storage.getItem(DRAFTS_STORAGE_KEY);
  expect(await writeNamedDraft(s => replaceSavedDraft(id, 'A', 'Other', s, other), driver))
    .toEqual({ ok: true, value: null });
  expect(driver.storage.getItem(DRAFTS_STORAGE_KEY)).toBe(stored);
  expect(driver.state.committed).toHaveLength(3);
  expect(await writeNamedDraft(s => rebindSavedDraft(owner, other, 'A', s), driver))
    .toEqual({ ok: true, value: true });
  expect(await edit('A', '')).toEqual({ ok: true, value: false });
  const record = draftRecord(driver.storage.getItem(DRAFTS_STORAGE_KEY));
  expect(record?.owners.get(id)).toEqual(other);
  expect(record?.drafts).toEqual({ [key]: 'A' });
  expect(record?.revision).toBe(driver.state.revision);
  expect(driver.state.committed).toHaveLength(4);
});
